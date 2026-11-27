use super::{Capture, EndpointFlow, EndpointPolicy};
use std::ffi::c_void;
use std::ptr::NonNull;

unsafe extern "C" {
    fn capy_audio_open(mode: u32, pid: u32, saved: *const u16, out: *mut *mut c_void) -> i32;
    fn capy_audio_close(stream: *mut c_void);
    fn capy_audio_read(stream: *mut c_void, pcm: *mut i16, capacity: u32, count: *mut u32) -> i32;
    fn capy_audio_write(stream: *mut c_void, pcm: *const i16, n: u32) -> i32;
    fn capy_audio_clock(stream: *mut c_void, micros: *mut u64) -> i32;
    fn capy_audio_space(stream: *mut c_void, count: *mut u32) -> i32;
    fn capy_audio_endpoint(capture: i32, role: i32, out: *mut u16, capacity: u32) -> i32;
    fn capy_audio_set_endpoint(role: i32, id: *const u16) -> i32;
    fn capy_audio_process_name(pid: u32, name: *mut u16, capacity: u32) -> i32;
    fn capy_audio_processes(pids: *mut u32, capacity: u32, count: *mut u32) -> i32;
}
fn check(hr: i32) -> Result<(), String> {
    if hr < 0 {
        Err(format!("Windows audio HRESULT 0x{hr:08x}"))
    } else {
        Ok(())
    }
}
/// Owned by the COM apartment that created it.
pub struct AudioStream {
    handle: NonNull<c_void>,
    capture: bool,
}
impl AudioStream {
    pub fn open_capture(capture: Capture) -> Result<Self, String> {
        Self::open(Some(capture), None)
    }
    pub fn open_render(journal: &std::path::Path) -> Result<Self, String> {
        Self::open(None, super::original_multimedia_endpoint(journal)?)
    }
    fn open(capture: Option<Capture>, saved: Option<String>) -> Result<Self, String> {
        let saved = saved.map(|id| id.encode_utf16().chain(Some(0)).collect::<Vec<_>>());
        let (mode, pid) = capture.map_or((0, 0), Capture::parameters);
        let mut raw = std::ptr::null_mut();
        unsafe {
            check(capy_audio_open(
                mode,
                pid,
                saved.as_ref().map_or(std::ptr::null(), |id| id.as_ptr()),
                &mut raw,
            ))?;
        }
        Ok(Self {
            handle: NonNull::new(raw).ok_or("missing WASAPI stream")?,
            capture: capture.is_some(),
        })
    }
    pub fn read(&mut self, frames: &mut [[i16; 2]]) -> Result<usize, String> {
        if !self.capture {
            return Err("render stream cannot capture".into());
        }
        let mut count = 0;
        unsafe {
            check(capy_audio_read(
                self.handle.as_ptr(),
                frames.as_mut_ptr().cast(),
                frames
                    .len()
                    .try_into()
                    .map_err(|_| "oversized WASAPI buffer")?,
                &mut count,
            ))?;
        }
        Ok(count as usize)
    }
    pub fn playback_clock(&self) -> Result<u64, String> {
        if self.capture {
            return Err("capture stream has no playback clock".into());
        }
        let mut micros = 0;
        unsafe {
            check(capy_audio_clock(self.handle.as_ptr(), &mut micros))?;
        }
        Ok(micros)
    }
    pub fn space(&self) -> Result<usize, String> {
        if self.capture {
            return Err("capture stream cannot render".into());
        }
        let mut count = 0;
        unsafe {
            check(capy_audio_space(self.handle.as_ptr(), &mut count))?;
        }
        Ok(count as usize)
    }
    pub fn write(&mut self, frames: &[[i16; 2]]) -> Result<(), String> {
        if self.capture {
            return Err("capture stream cannot render".into());
        }
        unsafe {
            check(capy_audio_write(
                self.handle.as_ptr(),
                frames.as_ptr().cast(),
                frames
                    .len()
                    .try_into()
                    .map_err(|_| "oversized WASAPI buffer")?,
            ))
        }
    }
}
impl Drop for AudioStream {
    fn drop(&mut self) {
        unsafe {
            capy_audio_close(self.handle.as_ptr());
        }
    }
}
#[derive(serde::Serialize)]
pub struct AudioProcess {
    pub pid: u32,
    pub name: String,
}
pub fn active_processes() -> Result<Vec<AudioProcess>, String> {
    let mut ids = [0; 256];
    let mut count = 0;
    unsafe {
        check(capy_audio_processes(ids.as_mut_ptr(), 256, &mut count))?;
    }
    Ok(ids[..count as usize]
        .iter()
        .map(|&pid| {
            let mut name = [0u16; 512];
            let available = unsafe { capy_audio_process_name(pid, name.as_mut_ptr(), 512) } != 0;
            AudioProcess {
                pid,
                name: if available {
                    String::from_utf16_lossy(
                        &name[..name.iter().position(|&v| v == 0).unwrap_or(512)],
                    )
                } else {
                    format!("PID {pid}")
                },
            }
        })
        .collect())
}
pub struct SystemPolicy;
fn endpoint(flow: EndpointFlow, role: i32) -> Result<String, String> {
    let mut id = [0u16; 1024];
    unsafe {
        check(capy_audio_endpoint(
            i32::from(matches!(flow, EndpointFlow::Capture)),
            role,
            id.as_mut_ptr(),
            id.len() as u32,
        ))?;
    }
    String::from_utf16(
        &id[..id
            .iter()
            .position(|v| *v == 0)
            .ok_or("invalid endpoint ID")?],
    )
    .map_err(|e| e.to_string())
}
impl EndpointPolicy for SystemPolicy {
    fn current(&self, flow: EndpointFlow, role: usize) -> Result<String, String> {
        endpoint(flow, role as i32)
    }
    fn virtual_endpoint(&self, flow: EndpointFlow) -> Result<String, String> {
        endpoint(flow, -1)
    }
    fn select(&mut self, _flow: EndpointFlow, role: usize, id: &str) -> Result<(), String> {
        let id: Vec<_> = id.encode_utf16().chain(Some(0)).collect();
        unsafe { check(capy_audio_set_endpoint(role as i32, id.as_ptr())) }
    }
}

unsafe extern "C" {
    fn capy_opus_open(encode: i32, channels: u32, hifi: i32, out: *mut *mut c_void) -> i32;
    fn capy_opus_process(
        codec: *mut c_void,
        input: *const u8,
        len: u32,
        out: *mut u8,
        capacity: u32,
        pts: u64,
        size: *mut u32,
    ) -> i32;
    fn capy_opus_close(codec: *mut c_void);
}
enum OpusBackend {
    MediaFoundation(NonNull<c_void>),
    Encoder(opus::Encoder),
    Decoder(opus::Decoder, usize),
}

pub struct MfOpus(OpusBackend);
impl MfOpus {
    pub fn open(encode: bool, channels: u8) -> Option<Self> {
        Self::open_with_quality(encode, channels, true)
    }
    pub fn open_with_quality(encode: bool, channels: u8, hifi: bool) -> Option<Self> {
        let mut raw = std::ptr::null_mut();
        if unsafe {
            check(capy_opus_open(
                encode.into(),
                channels.into(),
                hifi.into(),
                &mut raw,
            ))
        }
        .is_ok()
            && let Some(raw) = NonNull::new(raw)
        {
            return Some(Self(OpusBackend::MediaFoundation(raw)));
        }
        let layout = match channels {
            1 => opus::Channels::Mono,
            2 => opus::Channels::Stereo,
            _ => return None,
        };
        if encode {
            let mut encoder = opus::Encoder::new(48_000, layout, opus::Application::Audio).ok()?;
            let bitrate = if hifi {
                128_000 * i32::from(channels)
            } else {
                64_000
            };
            encoder.set_bitrate(opus::Bitrate::Bits(bitrate)).ok()?;
            encoder.set_vbr_constraint(true).ok()?;
            encoder.set_signal(opus::Signal::Music).ok()?;
            encoder.set_complexity(8).ok()?;
            Some(Self(OpusBackend::Encoder(encoder)))
        } else {
            Some(Self(OpusBackend::Decoder(
                opus::Decoder::new(48_000, layout).ok()?,
                usize::from(channels),
            )))
        }
    }
}
impl capyio_audio::codec::OpusBlockCodec for MfOpus {
    fn transform(&mut self, input: &[u8], output: &mut [u8], pts: u64) -> Option<usize> {
        let raw = match &mut self.0 {
            OpusBackend::MediaFoundation(raw) => *raw,
            OpusBackend::Encoder(codec) => {
                let mut samples = [0i16; 1920];
                let pcm = samples.get_mut(..input.len() / 2)?;
                for (sample, bytes) in pcm.iter_mut().zip(input.as_chunks::<2>().0) {
                    *sample = i16::from_le_bytes(*bytes);
                }
                return codec.encode(pcm, output).ok();
            }
            OpusBackend::Decoder(codec, channels) => {
                let mut samples = [0i16; 1920];
                let capacity = (output.len() / 2).min(samples.len());
                let pcm = &mut samples[..capacity];
                let frames = codec.decode(input, pcm, false).ok()?;
                let count = frames * *channels;
                for (sample, bytes) in pcm[..count].iter().zip(output.as_chunks_mut::<2>().0) {
                    *bytes = sample.to_le_bytes();
                }
                return Some(count * 2);
            }
        };
        let mut n = 0;
        let hr = unsafe {
            capy_opus_process(
                raw.as_ptr(),
                input.as_ptr(),
                input.len().try_into().ok()?,
                output.as_mut_ptr(),
                output.len().try_into().ok()?,
                pts,
                &mut n,
            )
        };
        #[cfg(test)]
        if hr < 0 {
            eprintln!("MFT Process HRESULT 0x{:08x} size={n}", hr as u32);
        }
        check(hr).ok()?;
        Some(n as usize)
    }
}
impl Drop for MfOpus {
    fn drop(&mut self) {
        if let OpusBackend::MediaFoundation(raw) = &self.0 {
            unsafe { capy_opus_close(raw.as_ptr()) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capyio_audio::codec::OpusBlockCodec;

    #[test]
    #[ignore = "activates WASAPI only for this test process tree"]
    fn process_loopback_opens_only_the_test_process() {
        let pid = std::num::NonZeroU32::new(std::process::id()).unwrap();
        let mut stream = AudioStream::open_capture(Capture::Include(pid)).unwrap();
        let mut pcm = [[0; 2]; 4096];
        let count = stream.read(&mut pcm).unwrap();
        assert!(count <= pcm.len());
        println!("Activated include-self process loopback and read {count} frames.");
    }

    #[test]
    fn hifi_opus_round_trips_20ms_at_both_channel_counts() {
        for channels in [1u8, 2] {
            let mut encoder = MfOpus::open(true, channels).expect("Windows Opus encoder");
            let mut decoder = MfOpus::open(false, channels).expect("Windows Opus decoder");
            let mut encoded = [0u8; 960];
            let mut decoded = [0u8; 3840];
            let mut pcm = Vec::new();
            for frame in 0..960 {
                for channel in 0..channels {
                    let phase = frame as f32 * (0.07 + 0.03 * f32::from(channel));
                    pcm.extend_from_slice(&((phase.sin() * 18000.0) as i16).to_le_bytes());
                }
            }
            let size = encoder
                .transform(&pcm, &mut encoded, 0)
                .expect("Opus packet");
            assert!((1..=960).contains(&size));
            assert_eq!(
                decoder.transform(&encoded[..size], &mut decoded, 0),
                Some(pcm.len())
            );
            assert!(decoded[..pcm.len()].iter().any(|&value| value != 0));
        }
    }

    #[test]
    #[ignore = "read-only inventory of installed Media Foundation transforms"]
    fn installed_opus_transforms() {
        for channels in [1u8, 2] {
            let encoder = MfOpus::open(true, channels).is_some();
            let mut decoder = MfOpus::open(false, channels);
            let mut out = [0; 3840];
            let decoded = decoder
                .as_mut()
                .and_then(|c| c.transform(&[0xf8, 0xff, 0xfe], &mut out, 0));
            println!(
                "channels={channels} encoder={encoder} decoder={} silence_bytes={decoded:?}",
                decoder.is_some()
            );
            if decoder.is_some() {
                assert_eq!(decoded, Some(960 * 2 * usize::from(channels)));
            }
        }
    }
}
