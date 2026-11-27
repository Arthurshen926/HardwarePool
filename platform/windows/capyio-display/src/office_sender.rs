//! Route-scoped worker for an already leased extended monitor and two prepared CDP1 streams.
use crate::{
    IddConnectedMonitor, IddMonitorMode, duplication::DesktopDuplication,
    hardware_codec::HardwareEncoder,
};
use capyio_display::PictureRequest;
use capyio_display_transport::{
    cursor::{CursorPosition, CursorShape},
    office_video::{OfficeCodec, OfficePicture},
};
use capyio_transport::{Delivery, Error, MediaChannel, PreparedMedia};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct EncoderMode {
    pub monitor: IddMonitorMode,
    pub codec: OfficeCodec,
    pub chroma444: bool,
    pub bitrate: u32,
}
#[derive(Default)]
struct PointerState {
    pos: Option<CursorPosition>,
    shape: Option<Arc<CursorShape>>,
}

/// The native Route owner supplies revocation and monitors the result. On return every
/// network worker is joined and capture and codec references have been released.
pub enum Source {
    Extended(IddConnectedMonitor),
    Mirror(crate::wgc::PickerSelectedTarget),
}
enum Capture {
    Extended(DesktopDuplication),
    Mirror(crate::office_mirror::Mirror),
}
pub fn run(
    source: Source,
    mode: EncoderMode,
    video: PreparedMedia,
    cursor: PreparedMedia,
    revoked: Arc<AtomicBool>,
    first_sent: Arc<AtomicBool>,
) -> Result<(), String> {
    if video.mode != Delivery::OrderedReliable || cursor.mode != Delivery::DeadlineDatagram {
        return Err("display stream delivery mismatch".into());
    }
    let mut video = video
        .activate(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let cursor = cursor
        .activate(Duration::from_secs(3))
        .map_err(|e| e.to_string())?;
    let halted = AtomicBool::new(false);
    // Initialize COM/Media Foundation on this worker before creating a WGC session.
    let _media = crate::hardware_codec::MediaThread::start().map_err(|e| e.to_string())?;
    let mut capture = match source {
        Source::Extended(m) => {
            Capture::Extended(DesktopDuplication::open(m, mode.monitor).map_err(|e| e.to_string())?)
        }
        Source::Mirror(t) => {
            Capture::Mirror(crate::office_mirror::Mirror::open(t).map_err(|e| e.to_string())?)
        }
    };
    let (device, input) = match &capture {
        Capture::Extended(v) => (v.device(), (mode.monitor.width, mode.monitor.height)),
        Capture::Mirror(v) => (&v.device, v.size),
    };
    let mut encoder = HardwareEncoder::open_for_input(
        device,
        input,
        mode.monitor,
        mode.codec,
        mode.chroma444,
        mode.bitrate,
    )
    .map_err(|e| e.to_string())?;
    let refresh = AtomicBool::new(false);
    let pointer = Mutex::new(PointerState::default());
    let (pictures, queue) = mpsc::sync_channel::<OfficePicture>(2);
    thread::scope(|scope| {
        let halted = &halted;
        let revoked = &*revoked;
        let v = scope.spawn(move || {
            while !revoked.load(Ordering::Acquire) && !halted.load(Ordering::Acquire) {
                match queue.recv_timeout(Duration::from_millis(20)) {
                    Ok(p) => {
                        if let Err(e) = p.send(&mut video, Instant::now() + Duration::from_secs(2))
                        {
                            halted.store(true, Ordering::Release);
                            return Err(e.to_string());
                        }
                        first_sent.store(true, Ordering::Release);
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        if let Err(e) = video.poll_outbound(Instant::now() + Duration::from_secs(2))
                        {
                            halted.store(true, Ordering::Release);
                            return Err(e.to_string());
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return video
                            .flush(Instant::now() + Duration::from_secs(2))
                            .map_err(|e| e.to_string());
                    }
                }
            }
            Ok(())
        });
        let c = scope.spawn(|| {
            let result = send_cursor(cursor, &pointer, revoked, halted, &refresh);
            halted.store(true, Ordering::Release);
            result.map_err(|e| e.to_string())
        });
        let capture_result = (|| {
            let clock = Instant::now();
            let mut pending = None;
            let mut latest = None;
            let mut initial = true;
            let mut in_flight = 0u32;
            let mut queued = None;
            while !revoked.load(Ordering::Acquire) && !halted.load(Ordering::Acquire) {
                if queued.is_none()
                    && let Some(p) = encoder.poll().map_err(|e| e.to_string())?
                {
                    in_flight = in_flight.saturating_sub(1);
                    queued = Some(p);
                }
                if let Some(p) = queued.take() {
                    match pictures.try_send(p) {
                        Ok(()) => {}
                        Err(mpsc::TrySendError::Full(p)) => queued = Some(p),
                        Err(mpsc::TrySendError::Disconnected(_)) => {
                            return Err("display media stopped".into());
                        }
                    }
                }
                let timeout = if in_flight != 0 || pending.is_some() {
                    Duration::from_millis(2)
                } else {
                    Duration::from_millis(50)
                };
                let u = match &mut capture {
                    Capture::Extended(v) => v.poll(timeout),
                    Capture::Mirror(v) => v.poll(timeout),
                }
                .map_err(|e| e.to_string())?;
                if u.pointer.is_some() || u.shape.is_some() {
                    let mut p = pointer.lock().map_err(|_| "cursor state unavailable")?;
                    if let Some(s) = u.shape {
                        p.shape = Some(Arc::new(s.clone()));
                    }
                    if let Some(pos) = u.pointer {
                        p.pos = Some(pos);
                    }
                }
                if let Some((req, texture)) = u.picture {
                    latest = Some(texture.clone());
                    pending = Some((req, texture.clone()));
                }
                if refresh.swap(false, Ordering::AcqRel)
                    && let Some(texture) = latest.as_ref()
                {
                    initial = true;
                    pending = Some((PictureRequest::Initial, texture.clone()));
                }
                if queued.is_none()
                    && in_flight < 3
                    && encoder.can_submit()
                    && let Some((req, texture)) = pending.take()
                {
                    encoder
                        .submit(
                            &texture,
                            if initial {
                                PictureRequest::Initial
                            } else {
                                req
                            },
                            clock.elapsed().as_micros() as i64,
                        )
                        .map_err(|e| e.to_string())?;
                    initial = false;
                    in_flight = in_flight
                        .checked_add(1)
                        .ok_or("encoder input counter exhausted")?;
                }
            }
            Ok::<_, String>(())
        })();
        halted.store(true, Ordering::Release);
        let video_result = v.join().map_err(|_| "display video worker failed")?;
        let cursor_result = c.join().map_err(|_| "display pointer worker failed")?;
        capture_result.and(video_result).and(cursor_result)
    })
}
fn send_cursor(
    mut channel: MediaChannel,
    state: &Mutex<PointerState>,
    stop: &AtomicBool,
    halted: &AtomicBool,
    refresh: &AtomicBool,
) -> Result<(), Error> {
    let mut last = None;
    let mut known = None;
    let mut confirmed = None;
    let mut next_retry = Instant::now();
    let mut next_shape = Instant::now();
    let mut next_refresh = Instant::now();
    let mut progress = None;
    let mut piece = 0;
    while !stop.load(Ordering::Acquire) && !halted.load(Ordering::Acquire) {
        let (pos, shape) = {
            let s = state.lock().map_err(|_| Error::Expired)?;
            (s.pos, s.shape.clone())
        };
        let now = Instant::now();
        if let Some(p) = pos {
            let deadline = now + Duration::from_millis(30);
            if last != Some(p) || (confirmed != Some(p) && now >= next_retry) {
                p.send(&mut channel, deadline)?;
                last = Some(p);
                next_retry = now + Duration::from_millis(80);
            }
            if p.visible
                && known != Some(p.shape)
                && now >= next_shape
                && let Some(s) = shape.filter(|s| s.id() == p.shape)
            {
                if progress != Some(s.id()) {
                    progress = Some(s.id());
                    piece = 0;
                }
                let mut units = s.packets().skip(piece).peekable();
                for _ in 0..8 {
                    let Some(unit) = units.next() else { break };
                    if !channel.send_deadline(&unit, deadline)? {
                        break;
                    }
                    piece += 1;
                }
                if units.peek().is_none() {
                    piece = 0;
                    next_shape = now + Duration::from_millis(80);
                }
            }
        }
        match channel.network_receive(Instant::now() + Duration::from_millis(3)) {
            Ok(b) if b == [4] => {
                if now >= next_refresh {
                    refresh.store(true, Ordering::Release);
                    last = None;
                    known = None;
                    confirmed = None;
                    piece = 0;
                    next_refresh = now + Duration::from_millis(500);
                }
            }
            Ok(mut b) if b.len() == 38 && b[0] == 3 => {
                b[0] = 1;
                let ack = CursorPosition::parse(&b)?;
                if ack.visible {
                    known = Some(ack.shape);
                }
                confirmed = Some(ack);
            }
            Ok(_) => return Err(Error::Invalid),
            Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
