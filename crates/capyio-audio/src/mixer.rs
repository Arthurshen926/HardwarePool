//! One render owner per physical Sink. Control and packet workers only share atomics.
use std::array;
use std::f64::consts::PI;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::ClockDriftEstimator;

pub const MIXER_INPUTS: usize = 8;
const RATE: f64 = 48_000.0;
const RING: usize = 8192;
const PHASES: usize = 256;
const TAPS: usize = 8;
const EMPTY: u64 = u64::MAX;
type Stereo = [f32; 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioBearer {
    Usb,
    Lan,
    Wireless,
    Tailscale,
}
impl AudioBearer {
    fn jitter_bounds(self) -> (u32, u32) {
        match self {
            Self::Usb => (480, 480),
            Self::Lan => (720, 1200),
            Self::Wireless | Self::Tailscale => (1200, 2880),
        }
    }
}

#[derive(Default)]
struct Cell {
    stamp: AtomicU64,
    samples: AtomicU64,
}

pub struct MixControls {
    gain: AtomicU32,
    mute: AtomicBool,
    peak: AtomicU32,
    rms: AtomicU32,
    delivered: AtomicU64,
}
impl MixControls {
    pub fn set_gain(&self, gain: f32) -> bool {
        if !(0.0..=2.0).contains(&gain) {
            return false;
        }
        self.gain.store(gain.to_bits(), Ordering::Relaxed);
        true
    }
    pub fn set_muted(&self, muted: bool) {
        self.mute.store(muted, Ordering::Relaxed);
    }
    pub fn gain(&self) -> f32 {
        f32::from_bits(self.gain.load(Ordering::Relaxed))
    }
    pub fn played_frames(&self) -> u64 {
        self.delivered.load(Ordering::Relaxed)
    }
    pub fn muted(&self) -> bool {
        self.mute.load(Ordering::Relaxed)
    }
    /// Post-fader sample peak and RMS of the last render quantum.
    pub fn levels(&self) -> (f32, f32) {
        (
            f32::from_bits(self.peak.load(Ordering::Relaxed)),
            f32::from_bits(self.rms.load(Ordering::Relaxed)),
        )
    }
}

struct Stream {
    ring: Box<[Cell]>,
    origin: AtomicU64,
    end: AtomicU64,
    retired: AtomicU64,
    ppm: AtomicU32,
    target: AtomicU32,
    controls: Arc<MixControls>,
}

pub struct PacketInput {
    stream: Arc<Stream>,
    estimator: ClockDriftEstimator,
    previous: Option<(u64, u64)>,
    jitter_frames: f64,
    bearer: AudioBearer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputResult {
    Accepted,
    Late,
    Duplicate,
    TooFarAhead,
    Invalid,
}

impl PacketInput {
    pub fn set_bearer(&mut self, bearer: AudioBearer) {
        self.bearer = bearer;
        self.update_target();
    }
    fn update_target(&self) {
        let (min, max) = self.bearer.jitter_bounds();
        self.stream.target.store(
            (min + (4.0 * self.jitter_frames) as u32).min(max),
            Ordering::Relaxed,
        );
    }
    /// A single producer per authenticated Route/epoch. Arrival is in the sink playback clock
    /// domain (microseconds). Frames are stereo 48 kHz; the Adapter duplicates a mono channel.
    pub fn push(&mut self, first: u64, frames: &[Stereo], arrival_us: u64) -> InputResult {
        if frames.is_empty()
            || frames.len() > 960
            || frames
                .iter()
                .flatten()
                .any(|v| !v.is_finite() || v.abs() > 1.0)
        {
            return InputResult::Invalid;
        }
        let Some(end) = first
            .checked_add(frames.len() as u64)
            .filter(|e| *e < EMPTY - RING as u64)
        else {
            return InputResult::Invalid;
        };
        let s = &self.stream;
        let origin = s.origin.load(Ordering::Acquire);
        let retired = if origin == EMPTY {
            first
        } else {
            s.retired.load(Ordering::Acquire)
        };
        if first < retired {
            return InputResult::Late;
        }
        if end - retired > RING as u64 {
            return InputResult::TooFarAhead;
        }
        // Reject the complete overlapping packet before publishing any of its frames.
        if (first..end).any(|i| s.ring[i as usize % RING].stamp.load(Ordering::Acquire) == i + 1) {
            return InputResult::Duplicate;
        }
        for (i, pair) in (first..end).zip(frames) {
            let cell = &s.ring[i as usize % RING];
            cell.samples.store(
                u64::from(pair[0].to_bits()) | (u64::from(pair[1].to_bits()) << 32),
                Ordering::Relaxed,
            );
            cell.stamp.store(i + 1, Ordering::Release);
        }
        if origin == EMPTY {
            s.retired.store(first, Ordering::Release);
            s.origin.store(first, Ordering::Release);
        }
        if self
            .previous
            .is_none_or(|(p, t)| first > p && arrival_us > t)
        {
            if let Some((p, t)) = self.previous {
                let transit = ((arrival_us - t) as f64 * (RATE / 1e6) - (first - p) as f64).abs();
                self.jitter_frames += (transit.min(2880.0) - self.jitter_frames) / 16.0;
                self.update_target();
            }
            if let Some(est) = self.estimator.observe(first, arrival_us) {
                s.ppm.store(
                    (est.drift_ppm.clamp(-500.0, 500.0) as f32).to_bits(),
                    Ordering::Relaxed,
                );
            }
            self.previous = Some((first, arrival_us));
        }
        s.end.fetch_max(end, Ordering::Release);
        InputResult::Accepted
    }
}

#[derive(Default)]
struct Phase {
    index: u64,
    fraction: f64,
}
impl Phase {
    fn step(&mut self, delta: f64) {
        let pos = self.fraction + delta;
        self.index = self.index.saturating_add(pos as u64);
        self.fraction = pos.fract();
    }
    fn ratio(&mut self, end: u64, target: u32, ppm: f32) -> f64 {
        let error = end.saturating_sub(self.index) as f64 - self.fraction - f64::from(target);
        if ppm.abs() < 3.0 && error.abs() <= 120.0 {
            // Re-enter the identity path at the nearest integer sample.
            self.index = self.index.saturating_add(self.fraction.round() as u64);
            self.fraction = 0.0;
            return 1.0;
        }
        1.0 + (f64::from(ppm) + error * 16.0).clamp(-500.0, 500.0) * 1e-6
    }
}

struct Lane {
    stream: Arc<Stream>,
    phase: Phase,
    primed: bool,
    gain: f32,
    previous: Stereo,
}
impl Lane {
    fn sample(&self, index: u64) -> Option<Stereo> {
        let c = &self.stream.ring[index as usize % RING];
        if c.stamp.load(Ordering::Acquire) != index.checked_add(1)? {
            return None;
        }
        let bits = c.samples.load(Ordering::Relaxed);
        Some([
            f32::from_bits(bits as u32),
            f32::from_bits((bits >> 32) as u32),
        ])
    }
    fn add(&mut self, out: &mut [Stereo], table: &[[f32; TAPS]], solo: bool) -> bool {
        let s = &self.stream;
        let end = s.end.load(Ordering::Acquire);
        let target = s.target.load(Ordering::Relaxed);
        if !self.primed {
            let origin = s.origin.load(Ordering::Acquire);
            if origin == EMPTY || end.saturating_sub(origin) < u64::from(target) {
                return false;
            }
            self.phase.index = origin;
            self.primed = true;
        }
        let ratio = self
            .phase
            .ratio(end, target, f32::from_bits(s.ppm.load(Ordering::Relaxed)));
        let wanted = if s.controls.muted() {
            0.0
        } else {
            s.controls.gain()
        };
        let exact =
            solo && ratio == 1.0 && self.phase.fraction == 0.0 && self.gain == 1.0 && wanted == 1.0;
        let mut delivered = 0;
        let mut peak = 0f32;
        let mut power = 0f64;
        for dest in out.iter_mut() {
            let base = self.phase.index;
            // The integer phase is an exact identity for lossless unity-rate playback.
            let pair = if let Some(center) = self.sample(base) {
                delivered += 1;
                if self.phase.fraction < 1.0 / PHASES as f64 {
                    center
                } else {
                    let mut pair = [0.0; 2];
                    for (tap, k) in table[(self.phase.fraction * PHASES as f64) as usize]
                        .iter()
                        .enumerate()
                    {
                        let value = base
                            .checked_add_signed(tap as i64 - 3)
                            .and_then(|i| self.sample(i))
                            .unwrap_or(center);
                        for ch in 0..2 {
                            pair[ch] += value[ch] * k;
                        }
                    }
                    pair
                }
            } else {
                // Deterministic short-gap PLC decays to silence.
                self.previous.map(|v| v * 0.985)
            };
            self.previous = pair;
            self.gain += (wanted - self.gain).clamp(-1.0 / 240.0, 1.0 / 240.0);
            for ch in 0..2 {
                let v = pair[ch] * self.gain;
                if exact {
                    dest[ch] = pair[ch];
                } else {
                    dest[ch] += v;
                }
                peak = peak.max(v.abs());
                power += f64::from(v).powi(2);
            }
            self.phase.step(ratio);
        }
        s.retired
            .fetch_max(self.phase.index.saturating_sub(3), Ordering::Release);
        s.controls.delivered.fetch_add(delivered, Ordering::Relaxed);
        s.controls.peak.store(peak.to_bits(), Ordering::Relaxed);
        s.controls.rms.store(
            ((power / (2 * out.len()) as f64).sqrt() as f32).to_bits(),
            Ordering::Relaxed,
        );
        exact
    }
}

pub struct SinkMixer {
    lanes: [Option<Lane>; MIXER_INPUTS],
    kernels: Box<[[f32; TAPS]]>,
}
impl Default for SinkMixer {
    fn default() -> Self {
        let kernels = (0..PHASES)
            .map(|p| {
                let mut coeffs = array::from_fn(|i| {
                    let t = i as f64 - 3.0 - p as f64 / PHASES as f64;
                    let sinc = if t == 0.0 {
                        1.0
                    } else {
                        (PI * t).sin() / (PI * t)
                    };
                    (sinc * (0.5 + 0.5 * (PI * t / 4.0).cos())) as f32
                });
                let total: f32 = coeffs.iter().sum();
                for c in &mut coeffs {
                    *c /= total;
                }
                coeffs
            })
            .collect();
        Self {
            lanes: array::from_fn(|_| None),
            kernels,
        }
    }
}
impl SinkMixer {
    /// Attach/detach run between render quanta on the owner thread.
    pub fn attach(
        &mut self,
        bearer: AudioBearer,
    ) -> Option<(usize, PacketInput, Arc<MixControls>)> {
        let index = self.lanes.iter().position(Option::is_none)?;
        let controls = Arc::new(MixControls {
            gain: AtomicU32::new(1f32.to_bits()),
            mute: AtomicBool::new(false),
            peak: AtomicU32::new(0),
            rms: AtomicU32::new(0),
            delivered: AtomicU64::new(0),
        });
        let stream = Arc::new(Stream {
            ring: (0..RING).map(|_| Cell::default()).collect(),
            origin: AtomicU64::new(EMPTY),
            end: AtomicU64::new(0),
            retired: AtomicU64::new(0),
            ppm: AtomicU32::new(0),
            target: AtomicU32::new(bearer.jitter_bounds().0),
            controls: controls.clone(),
        });
        self.lanes[index] = Some(Lane {
            stream: stream.clone(),
            phase: Phase::default(),
            primed: false,
            gain: 1.0,
            previous: [0.0; 2],
        });
        Some((
            index,
            PacketInput {
                stream,
                estimator: ClockDriftEstimator::new(48000),
                previous: None,
                jitter_frames: 0.0,
                bearer,
            },
            controls,
        ))
    }
    pub fn detach(&mut self, index: usize) {
        if let Some(slot) = self.lanes.get_mut(index) {
            *slot = None;
        }
    }
    /// Fixed work per sample and input, no allocation, locks, I/O or logging.
    pub fn render(&mut self, out: &mut [Stereo]) {
        if out.is_empty() {
            return;
        }
        out.fill([0.0; 2]);
        let solo = self.lanes.iter().flatten().count() == 1;
        let mut exact = false;
        for lane in self.lanes.iter_mut().flatten() {
            exact |= lane.add(out, &self.kernels, solo);
        }
        if exact {
            return;
        }
        for sample in out.iter_mut().flatten() {
            let mag = sample.abs();
            if mag > 0.8 {
                *sample = (1.0 - 0.2 / (1.0 + (mag - 0.8) * 5.0)).copysign(*sample);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_deadband_preserves_every_single_input_sample_bit() {
        let mut mixer = SinkMixer::default();
        let (_, mut input, _) = mixer.attach(AudioBearer::Usb).unwrap();
        input.stream.ppm.store(2.5f32.to_bits(), Ordering::Relaxed);
        let samples: [Stereo; 600] =
            array::from_fn(|i| [((i as i16).wrapping_mul(809)) as f32 / 32768.0, -0.0]);
        assert_eq!(input.push(0, &samples, 0), InputResult::Accepted);
        let mut out = [[0.0; 2]; 480];
        mixer.render(&mut out);
        for (actual, expected) in out.iter().zip(samples) {
            assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
        }
    }

    #[test]
    fn drift_recovery_reenters_bit_exact_integer_phase() {
        let mut phase = Phase::default();
        let faster = phase.ratio(480, 480, 300.0);
        assert!(faster > 1.0);
        phase.step(480.0 * faster);
        let slower = phase.ratio(960, 480, -300.0);
        assert!(slower < 1.0);
        assert_ne!(phase.fraction, 0.0);
        assert_eq!(phase.ratio(960, 480, -2.9), 1.0);
        assert_eq!((phase.index, phase.fraction), (480, 0.0));
        assert!(phase.ratio(1081, 480, 0.0) > 1.0);
        assert!(phase.ratio(960, 480, 3.0) > 1.0);
    }

    #[test]
    #[ignore = "full four-hour sample-by-sample DSP run; use optimized profile"]
    fn four_hours_rendering_real_ajb_and_asrc() {
        let relative = (1.0 + 120e-6) / (1.0 - 80e-6);
        let mut mixer = SinkMixer::default();
        let (slot, mut producer, control) = mixer.attach(AudioBearer::Usb).unwrap();
        let signal: [[f32; 2]; 241] = std::array::from_fn(|i| {
            let x = (i as f32 * 0.025).sin() * 0.25;
            [x, -x]
        });
        let mut written = 0u64;
        for _ in 0..2 {
            assert_eq!(
                producer.push(
                    written,
                    &signal[..240],
                    (written as f64 / relative * 1e6 / RATE).round() as u64
                ),
                InputResult::Accepted
            );
            written += 240;
        }
        let mut out = [[0.0; 2]; 240];
        let mut worst = 0.0f64;
        for block in 1..=2_880_000u64 {
            mixer.render(&mut out);
            std::hint::black_box(&out);
            let end = 480 + (block as f64 * 240.0 * relative).floor() as u64;
            let n = (end - written) as usize;
            let arrival = (written as f64 / relative * 1e6 / RATE).round() as u64;
            assert_eq!(
                producer.push(written, &signal[..n], arrival),
                InputResult::Accepted
            );
            written = end;
            let phase = &mixer.lanes[slot].as_ref().unwrap().phase;
            worst = worst.max((written as f64 - phase.index as f64 - phase.fraction - 480.0).abs());
        }
        assert_eq!(control.played_frames(), 691_200_000);
        assert!(worst <= 2.0, "maximum occupancy excursion {worst}");
        println!(
            "rendered={} max_occupancy_error_frames={worst:.4} rejected_pushes=0 concealed_frames=0",
            control.played_frames()
        );
    }

    #[test]
    fn four_hours_of_relative_sample_clock_skew() {
        let target = 960;
        let mut estimator = ClockDriftEstimator::new(48_000);
        let mut phase = Phase::default();
        let mut worst = 0.0f64;
        let mut ppm = 0.0f32;
        // 10-ms render deadlines in the sink's clock. Source and sink are independently skewed.
        for block in 0..1_440_000u64 {
            let sink_us = block * 10_000;
            let written =
                (sink_us as f64 * RATE / 1e6 * (1.0 + 120e-6) / (1.0 - 80e-6)).floor() as u64;
            if let Some(est) = estimator.observe(written, sink_us) {
                ppm = est.drift_ppm as f32;
            }
            let end = written + u64::from(target);
            let fill = end as f64 - phase.index as f64 - phase.fraction;
            assert!((485.0..(RING - 960) as f64).contains(&fill));
            worst = worst.max((fill - f64::from(target)).abs());
            let ratio = phase.ratio(end, target, ppm);
            phase.step(480.0 * ratio);
        }
        assert!(worst <= 2.0, "maximum sample-frame excursion {worst}");
    }
}
