#[cfg(any(windows, test))]
use std::collections::VecDeque;

#[cfg(any(windows, test))]
const BYTES_PER_FRAME: usize = 4;
#[cfg(any(windows, test))]
const FRAMES_PER_PACKET: u32 = 480;
#[cfg(any(windows, test))]
const PACKET_BYTES: usize = FRAMES_PER_PACKET as usize * BYTES_PER_FRAME;
#[cfg(any(windows, test))]
const MAX_PENDING_BYTES: usize = 64 * 1024;

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    match windows_main() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn main() -> std::process::ExitCode {
    eprintln!("capyio-native-virtual-speaker is supported only on Windows");
    std::process::ExitCode::FAILURE
}

#[cfg(windows)]
fn windows_main() -> Result<(), String> {
    use std::{
        env,
        io::Write,
        thread,
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use capyio_audio::AudioMediaPacket;
    use capyio_native_audio_lan::{
        MAX_NATIVE_LAN_INFLIGHT_PACKETS, NativeLanEndpointConfig, NativeLanUdpEndpoint,
        NativeMicrophoneLaunch,
    };
    use capyio_windows_render_ring::RenderRingConsumer;

    let wall_ms = || {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u128::from(u64::MAX)) as u64
    };
    let mut arguments = env::args().skip(1).peekable();
    let inherited = arguments.peek().is_some_and(|s| s == "--cdp1-pipe");
    if inherited {
        arguments.next();
    }
    let launch =
        NativeMicrophoneLaunch::parse_speaker(&arguments.take(9).collect::<Vec<_>>(), wall_ms())?;
    let deadline = launch.deadline(wall_ms(), Instant::now())?;
    let peer = launch.peer;

    // The Broker creates the protected cross-session mapping before an
    // application opens CapyIO Speaker and AudioDG attaches the render APO.
    let mut ring = RenderRingConsumer::create_baseline().map_err(|error| error.to_string())?;
    let binding = launch.binding.clone();
    let mut endpoint = NativeLanUdpEndpoint::for_worker(
        inherited,
        launch.local.into(),
        NativeLanEndpointConfig {
            peer: peer.into(),
            read_timeout: Duration::from_millis(50),
            inflight_packet_capacity: MAX_NATIVE_LAN_INFLIGHT_PACKETS,
        },
        binding.clone(),
    )
    .map_err(|error| error.to_string())?;
    let mut accumulator = PcmPacketAccumulator::new();
    let mut pcm_block = Vec::with_capacity(8 * 1024);
    let mut sequence = 0_u64;
    let mut first_sample_index = 0_u64;
    let mut last_ring_dropped = 0_u64;
    let ready = if launch.expires_at_ms.is_some() {
        "native_virtual_speaker_route_v1=true"
    } else {
        "native_virtual_speaker=true"
    };
    println!(
        "{ready} local={} peer={} format=s16le/48000/stereo ring=Global\\CapyIO.RenderRing.v1",
        endpoint.local_addr().map_err(|error| error.to_string())?,
        peer
    );
    std::io::stdout()
        .flush()
        .map_err(|error| format!("flush native speaker readiness: {error}"))?;

    loop {
        if !launch.is_live(deadline, wall_ms(), Instant::now()) {
            break;
        }
        match ring.try_read_s16le(&mut pcm_block) {
            Ok(true) => {
                let (_, ring_dropped) = ring.counters();
                if ring_dropped != last_ring_dropped {
                    accumulator.mark_discontinuity();
                    last_ring_dropped = ring_dropped;
                }
                let dropped_frames = accumulator.push(&pcm_block)?;
                first_sample_index = first_sample_index.wrapping_add(dropped_frames);
                while let Some((payload, discontinuity)) = accumulator.pop_packet() {
                    endpoint
                        .send_packet(&AudioMediaPacket {
                            stream_id: binding.stream_id,
                            stream_epoch: binding.stream_epoch,
                            sequence,
                            source_timestamp_micros: first_sample_index * 1_000_000 / 48_000,
                            first_sample_index,
                            sample_count: FRAMES_PER_PACKET,
                            discontinuity: sequence == 0 || discontinuity,
                            payload,
                        })
                        .map_err(|error| error.to_string())?;
                    sequence = sequence.wrapping_add(1);
                    first_sample_index =
                        first_sample_index.wrapping_add(u64::from(FRAMES_PER_PACKET));
                }
            }
            Ok(false) => thread::sleep(Duration::from_millis(2)),
            Err(error) => return Err(error.to_string()),
        }
    }

    let (ring_produced, ring_dropped) = ring.counters();
    let (
        attach_attempts,
        attach_successes,
        attach_sample_rate,
        attach_channels,
        attach_stage,
        attach_error,
    ) = ring.attach_diagnostics();
    let stats = endpoint.metrics();
    println!(
        "bridge_complete=true ring_produced={} ring_dropped={} attach_attempts={} attach_successes={} attach_sample_rate={} attach_channels={} attach_stage={} attach_error={} packets_sent={} datagrams_sent={} bytes_sent={} accumulator_dropped_bytes={}",
        ring_produced,
        ring_dropped,
        attach_attempts,
        attach_successes,
        attach_sample_rate,
        attach_channels,
        attach_stage,
        attach_error,
        stats.packets_sent,
        stats.datagrams_sent,
        stats.bytes_sent,
        accumulator.dropped_bytes,
    );
    Ok(())
}

#[cfg(any(windows, test))]
struct PcmPacketAccumulator {
    pending: VecDeque<u8>,
    discontinuity: bool,
    dropped_bytes: u64,
}

#[cfg(any(windows, test))]
impl PcmPacketAccumulator {
    fn new() -> Self {
        Self {
            pending: VecDeque::with_capacity(MAX_PENDING_BYTES),
            discontinuity: true,
            dropped_bytes: 0,
        }
    }

    fn push(&mut self, block: &[u8]) -> Result<u64, String> {
        if block.is_empty() || !block.len().is_multiple_of(BYTES_PER_FRAME) {
            return Err("render ring produced an empty or frame-misaligned PCM block".to_owned());
        }
        if block.len() > MAX_PENDING_BYTES {
            return Err("render ring PCM block exceeds the native accumulator bound".to_owned());
        }
        let mut dropped_frames = 0_u64;
        if self.pending.len() + block.len() > MAX_PENDING_BYTES {
            let dropped = self.pending.len();
            self.dropped_bytes = self.dropped_bytes.saturating_add(dropped as u64);
            dropped_frames = (dropped / BYTES_PER_FRAME) as u64;
            self.pending.clear();
            self.discontinuity = true;
        }
        self.pending.extend(block);
        Ok(dropped_frames)
    }

    fn pop_packet(&mut self) -> Option<(Vec<u8>, bool)> {
        if self.pending.len() < PACKET_BYTES {
            return None;
        }
        let payload = self.pending.drain(..PACKET_BYTES).collect();
        let discontinuity = std::mem::take(&mut self.discontinuity);
        Some((payload, discontinuity))
    }

    #[cfg(windows)]
    fn mark_discontinuity(&mut self) {
        self.discontinuity = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulator_emits_exact_packets_across_ring_blocks() {
        let mut accumulator = PcmPacketAccumulator::new();
        accumulator.push(&vec![1; 1_000]).unwrap();
        assert!(accumulator.pop_packet().is_none());
        accumulator.push(&vec![2; 2_840]).unwrap();
        let (first, discontinuity) = accumulator.pop_packet().unwrap();
        let (second, second_discontinuity) = accumulator.pop_packet().unwrap();
        assert_eq!(first.len(), PACKET_BYTES);
        assert_eq!(second.len(), PACKET_BYTES);
        assert!(discontinuity);
        assert!(!second_discontinuity);
        assert!(accumulator.pop_packet().is_none());
    }

    #[test]
    fn accumulator_pressure_is_bounded_and_discontinuous() {
        let mut accumulator = PcmPacketAccumulator::new();
        accumulator.push(&vec![1; MAX_PENDING_BYTES]).unwrap();
        accumulator.push(&[2; BYTES_PER_FRAME]).unwrap();
        assert_eq!(accumulator.pending.len(), BYTES_PER_FRAME);
        assert_eq!(accumulator.dropped_bytes, MAX_PENDING_BYTES as u64);
        assert!(accumulator.discontinuity);
        assert!(accumulator.push(&[0; 3]).is_err());
    }
}
