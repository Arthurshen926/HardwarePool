//! D3D11 hardware encoder on the capture adapter. One instance per display epoch.
use crate::{IddMonitorMode, gpu_video::VideoProcessor};
use capyio_display::PictureRequest;
use capyio_display_transport::office_video::{OfficeCodec, OfficePicture};
use std::{
    marker::PhantomData,
    mem::ManuallyDrop,
    ptr,
    rc::Rc,
    thread,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Foundation::{E_FAIL, E_INVALIDARG},
        Graphics::{
            Direct3D11::*,
            Dxgi::{Common::*, IDXGIDevice},
        },
        Media::MediaFoundation::*,
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::{Error, GUID, Interface, Result},
};

/// Balance COM and MF on the same worker thread after releasing every codec and surface.
pub(super) struct MediaThread(PhantomData<Rc<()>>);
impl MediaThread {
    pub(super) fn start() -> Result<Self> {
        unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).ok()? };
        if let Err(e) = unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) } {
            unsafe { CoUninitialize() };
            return Err(e);
        }
        Ok(Self(PhantomData))
    }
}
impl Drop for MediaThread {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

fn subtype(codec: OfficeCodec) -> GUID {
    match codec {
        OfficeCodec::Avc => MFVideoFormat_H264,
        OfficeCodec::Hevc => MFVideoFormat_HEVC,
    }
}
pub(super) fn video_type(mode: IddMonitorMode, format: GUID) -> Result<IMFMediaType> {
    let ty = unsafe { MFCreateMediaType()? };
    unsafe {
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        ty.SetGUID(&MF_MT_SUBTYPE, &format)?;
        ty.SetUINT64(
            &MF_MT_FRAME_SIZE,
            (u64::from(mode.width) << 32) | u64::from(mode.height),
        )?;
        ty.SetUINT64(
            &MF_MT_FRAME_RATE,
            (u64::from(mode.refresh_millihz) << 32) | 1000,
        )?;
        ty.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1_u64 << 32) | 1)?;
        ty.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        ty.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
        ty.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
        ty.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
    }
    Ok(ty)
}
pub(super) fn device_manager(device: &ID3D11Device) -> Result<IMFDXGIDeviceManager> {
    let mut token = 0;
    let mut manager = None;
    unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
    let manager = manager.ok_or(E_FAIL)?;
    unsafe {
        let multithread: ID3D11Multithread = device.cast()?;
        let _ = multithread.SetMultithreadProtected(true);
        manager.ResetDevice(device, token)?;
    }
    Ok(manager)
}
fn encoders(device: &ID3D11Device, codec: OfficeCodec) -> Result<Vec<IMFActivate>> {
    let desc = unsafe { device.cast::<IDXGIDevice>()?.GetAdapter()?.GetDesc()? };
    let luid =
        (u64::from(desc.AdapterLuid.HighPart as u32) << 32) | u64::from(desc.AdapterLuid.LowPart);
    let mut attrs = None;
    unsafe { MFCreateAttributes(&mut attrs, 1)? };
    let attrs = attrs.ok_or(E_FAIL)?;
    unsafe { attrs.SetUINT64(&MFT_ENUM_ADAPTER_LUID, luid)? };
    let out = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: subtype(codec),
    };
    let mut raw = ptr::null_mut();
    let mut count = 0;
    unsafe {
        MFTEnum2(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&out),
            &attrs,
            &mut raw,
            &mut count,
        )?
    };
    if raw.is_null() {
        return Ok(vec![]);
    }
    // MF allocated count initialized interface pointers with CoTaskMemAlloc.
    let entries = unsafe { std::slice::from_raw_parts_mut(raw, count as usize) };
    let result = entries.iter_mut().filter_map(Option::take).collect();
    unsafe { CoTaskMemFree(Some(raw.cast())) };
    Ok(result)
}

enum RefinementSettings {
    MaxQp(windows::Win32::System::Variant::VARIANT),
    Fixed {
        rate: windows::Win32::System::Variant::VARIANT,
        qp: windows::Win32::System::Variant::VARIANT,
    },
}
impl RefinementSettings {
    fn apply(api: &ICodecAPI) -> Result<Self> {
        unsafe {
            if let Ok(old) = api.GetValue(&CODECAPI_AVEncVideoMaxQP)
                && api
                    .SetValue(&CODECAPI_AVEncVideoMaxQP, &4u32.into())
                    .is_ok()
            {
                return Ok(Self::MaxQp(old));
            }
            let qp = api.GetValue(&CODECAPI_AVEncVideoEncodeQP)?;
            let rate = api.GetValue(&CODECAPI_AVEncCommonRateControlMode)?;
            api.SetValue(
                &CODECAPI_AVEncCommonRateControlMode,
                &(eAVEncCommonRateControlMode_Quality.0 as u32).into(),
            )?;
            if let Err(e) = api.SetValue(
                &CODECAPI_AVEncVideoEncodeQP,
                &0x0004_0004_0004_0004_u64.into(),
            ) {
                api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rate)?;
                return Err(e);
            }
            Ok(Self::Fixed { rate, qp })
        }
    }
    fn restore(self, api: &ICodecAPI) -> Result<()> {
        unsafe {
            match self {
                Self::MaxQp(old) => api.SetValue(&CODECAPI_AVEncVideoMaxQP, &old),
                Self::Fixed { rate, qp } => {
                    api.SetValue(&CODECAPI_AVEncVideoEncodeQP, &qp)?;
                    api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &rate)
                }
            }
        }
    }
}
pub struct HardwareEncoder {
    transform: IMFTransform,
    events: IMFMediaEventGenerator,
    controls: ICodecAPI,
    processor: VideoProcessor,
    codec: OfficeCodec,
    chroma444: bool,
    frame_hns: i64,
    input_credits: u32,
    restore_quality: Option<RefinementSettings>,
    _manager: IMFDXGIDeviceManager,
    _thread: MediaThread,
}
impl HardwareEncoder {
    /// The caller supplies the receiver's actual supported codec/chroma combinations.
    pub fn open(
        device: &ID3D11Device,
        mode: IddMonitorMode,
        codec: OfficeCodec,
        chroma444: bool,
        bitrate: u32,
    ) -> Result<Self> {
        Self::open_for_input(
            device,
            (mode.width, mode.height),
            mode,
            codec,
            chroma444,
            bitrate,
        )
    }
    pub(super) fn open_for_input(
        device: &ID3D11Device,
        input: (u32, u32),
        mode: IddMonitorMode,
        codec: OfficeCodec,
        chroma444: bool,
        bitrate: u32,
    ) -> Result<Self> {
        mode.validate_desktop().map_err(|_| E_INVALIDARG)?;
        if !(60_000..=120_000).contains(&mode.refresh_millihz)
            || !(1_000_000..=200_000_000).contains(&bitrate)
        {
            return Err(E_INVALIDARG.into());
        }
        let thread = MediaThread::start()?;
        let manager = device_manager(device)?;
        let mut processor = VideoProcessor::new(
            device,
            input,
            (mode.width, mode.height),
            mode.refresh_millihz,
            true,
        )?;
        processor.prepare_encoding(if chroma444 {
            DXGI_FORMAT_AYUV
        } else {
            DXGI_FORMAT_NV12
        })?;
        let mut last = Error::new(E_FAIL, "no matching hardware encoder on capture adapter");
        for activation in encoders(device, codec)? {
            let transform: IMFTransform = match unsafe { activation.ActivateObject() } {
                Ok(v) => v,
                Err(e) => {
                    last = e;
                    continue;
                }
            };
            let setup = (|| -> Result<(IMFMediaEventGenerator, ICodecAPI)> {
                let attrs = unsafe { transform.GetAttributes()? };
                unsafe { attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)? };
                if unsafe { attrs.GetUINT32(&MF_SA_D3D11_AWARE) }.unwrap_or(0) == 0 {
                    return Err(E_FAIL.into());
                }
                let controls: ICodecAPI = transform.cast()?;
                let output = video_type(mode, subtype(codec))?;
                let profile = match (codec, chroma444) {
                    (OfficeCodec::Hevc, true) => eAVEncH265VProfile_Main_444_8.0,
                    (OfficeCodec::Hevc, false) => eAVEncH265VProfile_Main_420_8.0,
                    (OfficeCodec::Avc, true) => eAVEncH264VProfile_444.0,
                    (OfficeCodec::Avc, false) => eAVEncH264VProfile_High.0,
                };
                let input = video_type(
                    mode,
                    if chroma444 {
                        MFVideoFormat_AYUV
                    } else {
                        MFVideoFormat_NV12
                    },
                )?;
                unsafe {
                    transform
                        .ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, manager.as_raw() as usize)?;
                    let _ = attrs.SetUINT32(&MF_LOW_LATENCY, 1);
                    let _ = controls.SetValue(&CODECAPI_AVLowLatencyMode, &true.into());
                    let _ = controls.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &0u32.into());
                    controls
                        .SetValue(
                            &CODECAPI_AVEncCommonRateControlMode,
                            &(eAVEncCommonRateControlMode_LowDelayVBR.0 as u32).into(),
                        )
                        .or_else(|_| {
                            controls.SetValue(
                                &CODECAPI_AVEncCommonRateControlMode,
                                &(eAVEncCommonRateControlMode_CBR.0 as u32).into(),
                            )
                        })?;
                    output.SetUINT32(&MF_MT_AVG_BITRATE, bitrate)?;
                    output.SetUINT32(&MF_MT_MPEG2_PROFILE, profile as u32)?;
                    transform.SetOutputType(0, &output, 0)?;
                    transform.SetInputType(0, &input, 0)?;
                    let events = transform.cast()?;
                    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
                    transform.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;
                    // Check the dynamic quality transition before the mode becomes selectable.
                    RefinementSettings::apply(&controls)?.restore(&controls)?;
                    Ok((events, controls))
                }
            })();
            match setup {
                Ok((events, controls)) => {
                    return Ok(Self {
                        transform,
                        events,
                        controls,
                        processor,
                        codec,
                        chroma444,
                        frame_hns: 10_000_000_000 / i64::from(mode.refresh_millihz),
                        input_credits: 0,
                        restore_quality: None,
                        _manager: manager,
                        _thread: thread,
                    });
                }
                Err(e) => {
                    unsafe {
                        let _ = activation.ShutdownObject();
                    }
                    last = e;
                }
            }
        }
        Err(last)
    }
    pub fn can_submit(&self) -> bool {
        self.input_credits != 0
    }
    /// Some hardware MFTs accept AYUV and a 4:4:4 profile, then emit 4:2:0.
    /// Prove the negotiated chroma with one private, synthetic GPU picture.
    pub(super) fn probe_chroma(
        &mut self,
        device: &ID3D11Device,
        mode: IddMonitorMode,
    ) -> Result<()> {
        if !self.chroma444 {
            return Ok(());
        }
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
            BindFlags: (D3D11_BIND_SHADER_RESOURCE | D3D11_BIND_RENDER_TARGET).0 as u32,
            ..Default::default()
        };
        let (mut texture, mut render_target) = (None, None);
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        }
        let texture = texture.ok_or(E_FAIL)?;
        unsafe {
            device.CreateRenderTargetView(&texture, None, Some(&mut render_target))?;
            device
                .GetImmediateContext()?
                .ClearRenderTargetView(&render_target.ok_or(E_FAIL)?, &[0., 0., 0., 1.]);
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        let mut submitted = false;
        while std::time::Instant::now() < until {
            if let Some(picture) = self.poll()? {
                return if picture.key {
                    Ok(())
                } else {
                    Err(E_FAIL.into())
                };
            }
            if !submitted && self.can_submit() {
                self.submit(&texture, PictureRequest::Initial, 0)?;
                submitted = true;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        Err(Error::new(E_FAIL, "4:4:4 encoder probe timed out"))
    }

    pub fn submit(
        &mut self,
        texture: &ID3D11Texture2D,
        request: PictureRequest,
        time_us: i64,
    ) -> Result<()> {
        if self.input_credits == 0 || time_us < 0 {
            return Err(MF_E_NOTACCEPTING.into());
        }
        let yuv = self
            .processor
            .convert(
                texture,
                if self.chroma444 {
                    DXGI_FORMAT_AYUV
                } else {
                    DXGI_FORMAT_NV12
                },
            )
            .map_err(|e| Error::new(e.code(), format!("GPU color conversion: {e}")))?;
        unsafe {
            let buffer = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, &yuv, 0, false)
                .map_err(|e| Error::new(e.code(), format!("DXGI sample buffer: {e}")))?;
            buffer
                .SetCurrentLength(buffer.cast::<IMF2DBuffer>()?.GetContiguousLength()?)
                .map_err(|e| Error::new(e.code(), format!("DXGI sample length: {e}")))?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(time_us.checked_mul(10).ok_or(E_INVALIDARG)?)?;
            sample.SetSampleDuration(self.frame_hns)?;
            if let Some(settings) = self.restore_quality.take() {
                settings.restore(&self.controls)?;
            }
            if request == PictureRequest::Refine {
                self.restore_quality = Some(RefinementSettings::apply(&self.controls)?);
            }
            if request != PictureRequest::Motion {
                self.controls
                    .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &1u32.into())?;
            }
            self.transform
                .ProcessInput(0, &sample, 0)
                .map_err(|e| Error::new(e.code(), format!("hardware encoder ProcessInput: {e}")))?;
        }
        self.input_credits -= 1;
        Ok(())
    }
    /// Poll while idle as an MFT can emit its last picture after the last capture event.
    pub fn poll(&mut self) -> Result<Option<OfficePicture>> {
        for _ in 0..32 {
            let event = match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(None),
                result => result?,
            };
            unsafe { event.GetStatus()?.ok()? };
            match unsafe { event.GetType()? } as i32 {
                n if n == METransformNeedInput.0 => {
                    self.input_credits = self.input_credits.checked_add(1).ok_or(E_FAIL)?
                }
                n if n == METransformHaveOutput.0 => return self.output().map(Some),
                _ => {}
            }
        }
        Ok(None)
    }
    fn output(&self) -> Result<OfficePicture> {
        let info = unsafe { self.transform.GetOutputStreamInfo(0)? };
        let supplied = if info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 == 0 {
            if info.cbSize > 16 * 1024 * 1024 {
                return Err(E_INVALIDARG.into());
            }
            let sample = unsafe { MFCreateSample()? };
            unsafe { sample.AddBuffer(&MFCreateMemoryBuffer(info.cbSize.max(1024 * 1024))?)? };
            Some(sample)
        } else {
            None
        };
        let mut b = MFT_OUTPUT_DATA_BUFFER {
            pSample: ManuallyDrop::new(supplied),
            ..Default::default()
        };
        let mut status = 0;
        let result = unsafe {
            self.transform
                .ProcessOutput(0, std::slice::from_mut(&mut b), &mut status)
        };
        let sample = unsafe { ManuallyDrop::take(&mut b.pSample) };
        drop(unsafe { ManuallyDrop::take(&mut b.pEvents) });
        result?;
        let sample = sample.ok_or(E_FAIL)?;
        if unsafe { sample.GetTotalLength()? } > 16 * 1024 * 1024 {
            return Err(E_INVALIDARG.into());
        }
        let bytes = unsafe { crate::mf_encoder::bytes_from_sample(&sample) }
            .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
        let mut annex_b = crate::mf_encoder::normalize_access_unit(&bytes)
            .map_err(|e| Error::new(E_FAIL, e.to_string()))?;
        let kinds = nal_kinds(self.codec, &annex_b);
        let key = unsafe { sample.GetUINT32(&MFSampleExtension_CleanPoint) }.unwrap_or(0) != 0
            || match self.codec {
                OfficeCodec::Avc => kinds.contains(&5),
                OfficeCodec::Hevc => kinds.iter().any(|n| (16..=21).contains(n)),
            };
        if key && !complete_config(self.codec, &kinds) {
            let ty = unsafe { self.transform.GetOutputCurrentType(0)? };
            let size = unsafe { ty.GetBlobSize(&MF_MT_MPEG_SEQUENCE_HEADER)? };
            if size == 0 || size > 65536 {
                return Err(E_INVALIDARG.into());
            }
            let mut config = vec![0; size as usize];
            unsafe { ty.GetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut config, None)? };
            let mut prefix = parameter_sets(self.codec, &config)?;
            prefix.append(&mut annex_b);
            annex_b = prefix;
        }
        if key && self.chroma444 && sps_chroma(self.codec, &annex_b) != Some(3) {
            return Err(Error::new(
                E_FAIL,
                "encoded SPS does not declare negotiated 4:4:4",
            ));
        }
        Ok(OfficePicture {
            codec: self.codec,
            key,
            presentation_us: u64::try_from(unsafe { sample.GetSampleTime()? })
                .map_err(|_| E_INVALIDARG)?
                / 10,
            annex_b,
        })
    }

    fn drain_for_shutdown(&self) -> Result<()> {
        unsafe {
            self.transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0)?;
            self.transform
                .ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            let event = match unsafe { self.events.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => {
                    thread::sleep(Duration::from_millis(1));
                    continue;
                }
                result => result?,
            };
            unsafe { event.GetStatus()?.ok()? };
            match unsafe { event.GetType()? } as i32 {
                n if n == METransformDrainComplete.0 => return Ok(()),
                n if n == METransformHaveOutput.0 => {
                    self.output()?;
                }
                _ => {}
            }
        }
        Err(Error::new(E_FAIL, "hardware encoder drain timed out"))
    }
}
impl Drop for HardwareEncoder {
    fn drop(&mut self) {
        // A flush alone can leave NVIDIA's asynchronous encode callback racing shutdown.
        let drained = self.drain_for_shutdown();
        unsafe {
            if let Err(error) = drained {
                eprintln!("Office display encoder drain failed: {error}");
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            }
            let _ = self
                .transform
                .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

/// Read only the bounded prefix through chroma_format_idc (H.264 and H.265 SPS).
fn sps_chroma(codec: OfficeCodec, data: &[u8]) -> Option<u32> {
    let start = data.windows(4).position(|w| {
        w[..3] == [0, 0, 1]
            && match codec {
                OfficeCodec::Avc => w[3] & 31 == 7,
                OfficeCodec::Hevc => (w[3] >> 1) & 63 == 33,
            }
    })? + if codec == OfficeCodec::Avc { 4 } else { 5 };
    let sps = data.get(start..)?;
    let end = &sps[..sps.len().min(256)];
    let len = end
        .windows(3)
        .position(|v| v == [0, 0, 1])
        .unwrap_or(end.len());
    let mut rbsp = [0u8; 256];
    let (mut bytes, mut zeros) = (0, 0);
    for &v in &end[..len] {
        if zeros == 2 && v == 3 {
            zeros = 0;
            continue;
        }
        rbsp[bytes] = v;
        bytes += 1;
        zeros = if v == 0 { (zeros + 1).min(2) } else { 0 };
    }
    let mut bits = SpsBits {
        bytes: &rbsp[..bytes],
        pos: 0,
    };
    match codec {
        OfficeCodec::Avc => {
            let profile = bits.read(8)?;
            bits.skip(16)?;
            bits.ue()?;
            if !matches!(
                profile,
                44 | 83 | 86 | 100 | 110 | 118 | 122 | 128 | 134 | 135 | 138 | 139 | 144 | 244
            ) {
                return Some(1);
            }
        }
        OfficeCodec::Hevc => {
            bits.skip(4)?;
            let layers = bits.read(3)? as usize;
            bits.skip(1 + 96)?;
            let mut sizes = [0; 7];
            for size in &mut sizes[..layers] {
                *size = bits.read(1)? as usize * 88 + bits.read(1)? as usize * 8;
            }
            if layers > 0 {
                bits.skip(2 * (8 - layers))?;
            }
            bits.skip(sizes.iter().sum())?;
            bits.ue()?;
        }
    }
    bits.ue()
}

struct SpsBits<'a> {
    bytes: &'a [u8],
    pos: usize,
}
impl SpsBits<'_> {
    fn skip(&mut self, n: usize) -> Option<()> {
        self.pos = self.pos.checked_add(n)?;
        (self.pos <= 8 * self.bytes.len()).then_some(())
    }
    fn read(&mut self, n: usize) -> Option<u32> {
        let start = self.pos;
        self.skip(n)?;
        Some((start..self.pos).fold(0, |v, i| {
            v << 1 | u32::from((self.bytes[i / 8] >> (7 - i % 8)) & 1)
        }))
    }
    fn ue(&mut self) -> Option<u32> {
        let mut leading = 0;
        while self.read(1)? == 0 {
            leading += 1;
            if leading > 30 {
                return None;
            }
        }
        Some((1 << leading) - 1 + self.read(leading)?)
    }
}

fn nal_kinds(codec: OfficeCodec, annex_b: &[u8]) -> std::collections::BTreeSet<u8> {
    annex_b
        .windows(4)
        .filter(|w| w[..3] == [0, 0, 1])
        .map(|w| match codec {
            OfficeCodec::Avc => w[3] & 31,
            OfficeCodec::Hevc => (w[3] >> 1) & 63,
        })
        .collect()
}
fn complete_config(codec: OfficeCodec, kinds: &std::collections::BTreeSet<u8>) -> bool {
    let required: &[u8] = match codec {
        OfficeCodec::Avc => &[7, 8],
        OfficeCodec::Hevc => &[32, 33, 34],
    };
    required.iter().all(|n| kinds.contains(n))
}
fn parameter_sets(codec: OfficeCodec, blob: &[u8]) -> Result<Vec<u8>> {
    if blob.starts_with(&[0, 0, 1]) || blob.starts_with(&[0, 0, 0, 1]) {
        return complete_config(codec, &nal_kinds(codec, blob))
            .then(|| blob.to_vec())
            .ok_or(E_INVALIDARG.into());
    }
    if codec == OfficeCodec::Avc {
        let (mut s, p) =
            crate::mf_encoder::parse_sequence_header(blob).map_err(|_| E_INVALIDARG)?;
        s.extend(p);
        return Ok(s);
    }
    // ISO/IEC 14496-15 HEVCDecoderConfigurationRecord. Only verified VPS/SPS/PPS
    // arrays belong in the independently decodable picture.
    if blob.len() < 23 || blob[0] != 1 {
        return Err(E_INVALIDARG.into());
    }
    let mut pos = 23;
    let mut result = Vec::new();
    for _ in 0..blob[22] {
        let h = blob.get(pos..pos + 3).ok_or(E_INVALIDARG)?;
        pos += 3;
        for _ in 0..u16::from_be_bytes([h[1], h[2]]) {
            let len = blob.get(pos..pos + 2).ok_or(E_INVALIDARG)?;
            pos += 2;
            let len = u16::from_be_bytes([len[0], len[1]]) as usize;
            let unit = blob
                .get(pos..pos + len)
                .filter(|u| u.len() >= 2)
                .ok_or(E_INVALIDARG)?;
            pos += len;
            let kind = (unit[0] >> 1) & 63;
            if kind != h[0] & 63 {
                return Err(E_INVALIDARG.into());
            }
            if (32..=34).contains(&kind) {
                result.extend([0, 0, 0, 1]);
                result.extend(unit);
            }
        }
    }
    if pos != blob.len() || !complete_config(codec, &nal_kinds(codec, &result)) {
        return Err(E_INVALIDARG.into());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independently_decodable_hevc_pictures_require_all_three_parameter_sets() {
        let mut config = vec![0; 23];
        config[0] = 1;
        config[22] = 3;
        for kind in [32, 33, 34] {
            config.extend([kind, 0, 1, 0, 2, kind << 1, 1]);
        }
        let units = parameter_sets(OfficeCodec::Hevc, &config).unwrap();
        assert!(complete_config(
            OfficeCodec::Hevc,
            &nal_kinds(OfficeCodec::Hevc, &units)
        ));
        config.pop();
        assert!(parameter_sets(OfficeCodec::Hevc, &config).is_err());
    }
}

#[cfg(test)]
mod gpu_tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_UNKNOWN,
            Dxgi::{CreateDXGIFactory1, DXGI_ERROR_NOT_FOUND, IDXGIFactory1},
        },
    };

    #[test]
    #[ignore = "requires the RTX 4090 and its installed hardware Media Foundation encoder"]
    fn rtx_4090_nv12_conversion_and_hardware_encode_3040x1904() {
        let factory: IDXGIFactory1 = unsafe { CreateDXGIFactory1() }.unwrap();
        let adapter = (0..)
            .map_while(|i| match unsafe { factory.EnumAdapters1(i) } {
                Err(e) if e.code() == DXGI_ERROR_NOT_FOUND => None,
                result => Some(result.unwrap()),
            })
            .find(|a| {
                let description = unsafe { a.GetDesc1() }.unwrap();
                String::from_utf16_lossy(&description.Description).contains("RTX 4090")
            })
            .expect("RTX 4090 adapter");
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
            )
        }
        .unwrap();
        let device = device.unwrap();
        let mode = IddMonitorMode {
            width: 3040,
            height: 1904,
            refresh_millihz: 60_000,
        };
        for (format, bytes_per_pixel) in [
            (DXGI_FORMAT_B8G8R8A8_UNORM, 4),
            (DXGI_FORMAT_R16G16B16A16_FLOAT, 8),
        ] {
            let mut encoder =
                HardwareEncoder::open(&device, mode, OfficeCodec::Hevc, false, 12_000_000)
                    .unwrap_or_else(|e| panic!("hardware encoder setup for {format:?}: {e}"));
            let mut texture = None;
            let desc = D3D11_TEXTURE2D_DESC {
                Width: mode.width,
                Height: mode.height,
                MipLevels: 1,
                ArraySize: 1,
                Format: format,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                ..Default::default()
            };
            // Use a fully initialized non-black synthetic texture. No screen capture occurs.
            let pixels = vec![0x38u8; (mode.width * mode.height * bytes_per_pixel) as usize];
            let data = D3D11_SUBRESOURCE_DATA {
                pSysMem: pixels.as_ptr().cast(),
                SysMemPitch: mode.width * bytes_per_pixel,
                ..Default::default()
            };
            unsafe { device.CreateTexture2D(&desc, Some(&data), Some(&mut texture)) }.unwrap();
            let texture = texture.unwrap();
            if format == DXGI_FORMAT_B8G8R8A8_UNORM {
                let mut raw_output = None;
                let raw_desc = D3D11_TEXTURE2D_DESC {
                    Format: DXGI_FORMAT_NV12,
                    BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
                    ..desc
                };
                unsafe { device.CreateTexture2D(&raw_desc, None, Some(&mut raw_output)) }.unwrap();
                match encoder.processor.blit(&texture, 0, &raw_output.unwrap()) {
                    Err(error) => println!("Direct SRV-only VideoProcessor probe: {error}"),
                    Ok(()) => println!("Driver accepted a direct SRV-only VideoProcessor input"),
                }
            }
            let deadline = Instant::now() + Duration::from_secs(5);
            let mut submitted = false;
            let picture = loop {
                if let Some(picture) = encoder.poll().unwrap() {
                    break picture;
                }
                assert!(
                    Instant::now() < deadline,
                    "hardware encoder timed out for {format:?}"
                );
                if !submitted && encoder.can_submit() {
                    encoder
                        .submit(&texture, PictureRequest::Initial, 0)
                        .unwrap_or_else(|e| panic!("3040x1904 SRV-only {format:?}: {e}"));
                    submitted = true;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            assert!(submitted && picture.key);
            println!("RTX 4090 3040x1904 {format:?}: NV12 conversion and HEVC key picture passed");
        }
    }
}
