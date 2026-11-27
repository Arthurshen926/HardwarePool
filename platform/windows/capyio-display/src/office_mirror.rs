//! Consent-visible WGC fallback. A picker target never identifies an arbitrary
//! global pointer coordinate space. WGC composites the selected target's cursor.
use crate::{
    duplication::DesktopUpdate,
    wgc::{self, PickerSelectedTarget},
};
use capyio_display::{DesktopMotion, PictureRequest};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFramePool, GraphicsCaptureDirtyRegionMode, GraphicsCaptureSession,
        },
        DirectX::DirectXPixelFormat,
    },
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG, E_POINTER, HWND},
        Graphics::Direct3D11::*,
        System::WinRT::{
            Direct3D11::IDirect3DDxgiInterfaceAccess, RO_INIT_SINGLETHREADED, RoInitialize,
            RoUninitialize,
        },
        UI::WindowsAndMessaging::*,
    },
    core::{Interface, Result, w},
};

/// The interactive DesktopHost starts a dedicated STA and pumps its own window.
pub fn pick() -> std::result::Result<PickerSelectedTarget, String> {
    thread::Builder::new()
        .name("capyio-display-picker".into())
        .spawn(|| {
            struct Apartment;
            impl Drop for Apartment {
                fn drop(&mut self) {
                    unsafe { RoUninitialize() };
                }
            }
            struct Owner(HWND);
            impl Drop for Owner {
                fn drop(&mut self) {
                    let _ = unsafe { DestroyWindow(self.0) };
                }
            }
            unsafe { RoInitialize(RO_INIT_SINGLETHREADED) }.map_err(|e| e.to_string())?;
            let _apartment = Apartment;
            let owner = Owner(
                unsafe {
                    CreateWindowExW(
                        WS_EX_APPWINDOW,
                        w!("STATIC"),
                        w!("CapyIO — choose a display or window"),
                        WS_OVERLAPPED | WS_CAPTION | WS_VISIBLE,
                        CW_USEDEFAULT,
                        CW_USEDEFAULT,
                        480,
                        100,
                        None,
                        None,
                        None,
                        None,
                    )
                }
                .map_err(|e| e.to_string())?,
            );
            let (send, recv) = mpsc::sync_channel(1);
            unsafe {
                wgc::begin_pick_target_for_window(owner.0, move |v| {
                    let _ = send.send(v);
                })
            }
            .map_err(|e| e.to_string())?;
            let until = Instant::now() + Duration::from_secs(35);
            while Instant::now() < until && unsafe { IsWindow(Some(owner.0)) }.as_bool() {
                let mut msg = MSG::default();
                unsafe {
                    while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                match recv.recv_timeout(Duration::from_millis(8)) {
                    Ok(v) => return v.map_err(|e| e.to_string()),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(_) => break,
                }
            }
            Err("display selection cancelled or timed out".into())
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "display picker thread failed")?
}

pub(super) struct Mirror {
    item: PickerSelectedTarget,
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    pub(super) device: ID3D11Device,
    ctx: ID3D11DeviceContext,
    latest: Option<ID3D11Texture2D>,
    motion: DesktopMotion,
    start: Instant,
    ready: mpsc::Receiver<()>,
    token: i64,
    closed: Arc<AtomicBool>,
    closed_token: i64,
    pub(super) size: (u32, u32),
}
impl Mirror {
    pub(super) fn open(item: PickerSelectedTarget) -> Result<Self> {
        let size = item.item.Size()?;
        if size.Width <= 0 || size.Height <= 0 || size.Width > 8192 || size.Height > 8192 {
            return Err(E_INVALIDARG.into());
        }
        let (device, ctx, interop) = wgc::create_d3d_device().map_err(|_| E_FAIL)?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &interop,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            2,
            size,
        )?;
        let session = pool.CreateCaptureSession(&item.item)?;
        session.SetIsBorderRequired(true)?;
        session.SetIsCursorCaptureEnabled(true)?;
        session.SetDirtyRegionMode(GraphicsCaptureDirtyRegionMode::ReportOnly)?;
        let (tx, ready) = mpsc::sync_channel(1);
        let token = pool.FrameArrived(&TypedEventHandler::new(move |_, _| {
            let _ = tx.try_send(());
            Ok(())
        }))?;
        let closed = Arc::new(AtomicBool::new(false));
        let signal = closed.clone();
        let closed_token = item.item.Closed(&TypedEventHandler::new(move |_, _| {
            signal.store(true, Ordering::Release);
            Ok(())
        }))?;
        session.StartCapture()?;
        Ok(Self {
            item,
            session,
            pool,
            device,
            ctx,
            latest: None,
            motion: Default::default(),
            start: Instant::now(),
            ready,
            token,
            closed,
            closed_token,
            size: (size.Width as u32, size.Height as u32),
        })
    }
    pub(super) fn poll(&mut self, timeout: Duration) -> Result<DesktopUpdate<'_>> {
        let now = self.start.elapsed();
        let wait = self
            .motion
            .deadline()
            .map_or(timeout, |d| d.saturating_sub(now).min(timeout));
        let _ = self.ready.recv_timeout(wait);
        if self.closed.load(Ordering::Acquire) {
            return Err(E_FAIL.into());
        }
        let mut request = None;
        for _ in 0..2 {
            let f = match self.pool.TryGetNextFrame() {
                Ok(f) => f,
                Err(e) if e.code() == E_POINTER => break,
                Err(e) => return Err(e),
            };
            let sz = f.ContentSize()?;
            if (sz.Width as u32, sz.Height as u32) != self.size {
                return Err(E_INVALIDARG.into());
            }
            let changed = f.DirtyRegions()?.Size()?;
            let action = self
                .motion
                .desktop(self.start.elapsed(), changed as usize, 0);
            if matches!(
                action,
                Some(PictureRequest::Motion | PictureRequest::Initial)
            ) {
                let texture: ID3D11Texture2D = unsafe {
                    f.Surface()?
                        .cast::<IDirect3DDxgiInterfaceAccess>()?
                        .GetInterface()?
                };
                if self.latest.is_none() {
                    let mut desc = Default::default();
                    unsafe { texture.GetDesc(&mut desc) };
                    // The retained RGB surface also feeds the fixed-function video processor.
                    desc.BindFlags =
                        (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32;
                    desc.MiscFlags = 0;
                    unsafe {
                        self.device
                            .CreateTexture2D(&desc, None, Some(&mut self.latest))?
                    };
                }
                unsafe {
                    self.ctx
                        .CopyResource(self.latest.as_ref().ok_or(E_FAIL)?, &texture)
                };
            }
            request = action.or(request);
            f.Close()?;
        }
        let request = request.or_else(|| self.motion.timer(self.start.elapsed()));
        Ok(DesktopUpdate {
            picture: request.zip(self.latest.as_ref()),
            pointer: None,
            shape: None,
        })
    }
}
impl Drop for Mirror {
    fn drop(&mut self) {
        let _ = self.item.item.RemoveClosed(self.closed_token);
        let _ = self.pool.RemoveFrameArrived(self.token);
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}
