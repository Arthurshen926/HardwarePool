use super::*;
use capyio_audio::{AudioMediaPacket, AudioMediaStreamBinding};
use capyio_control_link::media::MediaChannel;
use capyio_native_audio_lan::{
    NativeLanReassembler, NativeLanReassemblyOutcome, encode_native_lan_fragment,
    native_lan_fragment_count,
};
use capyio_windows_audio_hub::{AudioStream, Capture};
use std::sync::atomic::AtomicU64;

pub(super) fn capture(
    media: &mut MediaChannel,
    binding: &AudioMediaStreamBinding,
    wire: &mut capyio_native_audio_lan::cdp::AudioWire,
    source: Capture,
    deadline: impl Fn() -> Option<Instant>,
    progress: &AtomicU64,
) -> Result<(), String> {
    let mut device = AudioStream::open_capture(source)?;
    let mut buffer = [[0i16; 2]; 4096];
    let mut fragment = [0; 1200];
    let begin = Instant::now();
    let mut packet = AudioMediaPacket {
        stream_id: binding.stream_id,
        stream_epoch: binding.stream_epoch,
        sequence: 0,
        source_timestamp_micros: 0,
        first_sample_index: 0,
        sample_count: 480,
        discontinuity: false,
        payload: Vec::with_capacity(1920),
    };
    while deadline().is_some() {
        let read = device.read(&mut buffer)?;
        if read == 0 {
            thread::sleep(Duration::from_millis(1));
            continue;
        }
        for pair in &buffer[..read] {
            packet.payload.extend_from_slice(&pair[0].to_le_bytes());
            packet.payload.extend_from_slice(&pair[1].to_le_bytes());
            if packet.payload.len() != 1920 {
                continue;
            }
            packet.source_timestamp_micros = begin.elapsed().as_micros() as u64;
            for i in 0..native_lan_fragment_count(1920).map_err(|e| e.to_string())? {
                let n = encode_native_lan_fragment(binding, &packet, i, &mut fragment)
                    .map_err(|e| e.to_string())?;
                let Some(live) = deadline() else {
                    return Ok(());
                };
                wire.send(
                    media,
                    &fragment[..n],
                    live.min(Instant::now() + Duration::from_millis(60)),
                )?;
            }
            progress.fetch_add(480, Ordering::Relaxed);
            packet.sequence += 1;
            packet.first_sample_index += 480;
            packet.payload.clear();
        }
    }
    Ok(())
}
pub(super) fn playback(
    media: &mut MediaChannel,
    binding: &AudioMediaStreamBinding,
    wire: &mut capyio_native_audio_lan::cdp::AudioWire,
    peer: NodeId,
    name: String,
    deadline: impl Fn() -> Option<Instant>,
    played: Arc<AtomicU64>,
) -> Result<(), String> {
    let Some(live) = deadline() else {
        return Ok(());
    };
    let expires = |t: Instant| -> Result<u64, String> {
        Ok(unix_now_ms()? + t.saturating_duration_since(Instant::now()).as_millis() as u64)
    };
    let mut ingress = audio_hub::Ingress::new(
        binding.route_id,
        peer,
        name,
        wire.bearer(media),
        expires(live)?,
        played,
    )?;
    let mut assembler = NativeLanReassembler::new(binding.clone(), 8).map_err(|e| e.to_string())?;
    let mono = binding.selected_spec == capyio_audio::AudioStreamSpec::voice_interactive();
    let mut samples = [[0.0; 2]; 960];
    while let Some(live) = deadline() {
        if !ingress.live() {
            return Err("physical playback ended".into());
        }
        ingress.deadline.store(expires(live)?, Ordering::Release);
        let Some(fragment) =
            wire.receive(media, live.min(Instant::now() + Duration::from_millis(10)))?
        else {
            continue;
        };
        let NativeLanReassemblyOutcome::Complete(p) = assembler
            .push_datagram(&fragment)
            .map_err(|e| e.to_string())?
        else {
            continue;
        };
        let n = p.sample_count as usize;
        if n > samples.len() {
            return Err("oversized PCM frame".into());
        }
        let width = if mono { 2 } else { 4 };
        if p.payload.len() != n * width {
            return Err("invalid PCM frame".into());
        }
        for (out, b) in samples.iter_mut().zip(p.payload.chunks_exact(width)) {
            let left = f32::from(i16::from_le_bytes([b[0], b[1]])) / 32768.0;
            *out = [
                left,
                if mono {
                    left
                } else {
                    f32::from(i16::from_le_bytes([b[2], b[3]])) / 32768.0
                },
            ];
        }
        ingress.input.set_bearer(wire.bearer(media));
        ingress.input.push(
            p.first_sample_index,
            &samples[..n],
            ingress.clock.load(Ordering::Acquire),
        );
    }
    Ok(())
}
