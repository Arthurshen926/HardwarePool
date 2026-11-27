//! Per-direction authenticated audio worker. Source and Sink negotiate optional coding in
//! reciprocal offers; short feedback datagrams remain inside the same authorized binding.
use crate::adaptive::{AdaptiveAudio, Unit};
use capyio_audio::{AudioMediaStreamBinding, codec::OpusBlockCodec, mixer::AudioBearer};
use capyio_control_link::media::{AudioPrefix, MediaChannel, TransportError};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Default)]
struct FragmentSet {
    sequence: Option<u64>,
    seen: u64,
    expected: u64,
}

/// Delay a loss report by two source packets so normal fragment reordering does not
/// force an encoding change. A single missing part makes the entire PCM packet unusable.
#[derive(Default)]
struct FragmentHistory {
    oldest: Option<u64>,
    slots: [FragmentSet; 3],
}
impl FragmentHistory {
    fn observe(&mut self, seq: u64, part: u16, count: u16) -> bool {
        let first = *self.oldest.get_or_insert(seq);
        if seq < first {
            return false;
        }
        let retire = seq.saturating_sub(2).max(first);
        let mut lost = retire - first > 3;
        for old in first..retire.min(first.saturating_add(3)) {
            let slot = &self.slots[(old % 3) as usize];
            lost |= slot.sequence != Some(old) || slot.seen != slot.expected;
        }
        self.oldest = Some(retire);
        let slot = &mut self.slots[(seq % 3) as usize];
        if slot.sequence != Some(seq) {
            *slot = FragmentSet {
                sequence: Some(seq),
                seen: 0,
                expected: u64::MAX >> (64 - count),
            };
        }
        slot.seen |= 1 << part;
        lost
    }
}

const OPUS_RTT: Duration = Duration::from_millis(40);
const PCM_RECOVERY: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum AudioCodingPreference {
    #[default]
    Auto,
    Opus,
    Pcm,
}

impl AudioCodingPreference {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Opus => "opus",
            Self::Pcm => "pcm",
        }
    }
}

impl std::str::FromStr for AudioCodingPreference {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "auto" => Ok(Self::Auto),
            "opus" => Ok(Self::Opus),
            "pcm" => Ok(Self::Pcm),
            _ => Err("codingMode must be auto, opus, or pcm"),
        }
    }
}

#[derive(Clone, Default)]
pub struct AudioCodingControl(Arc<AtomicU8>);

impl AudioCodingControl {
    pub fn set(&self, preference: AudioCodingPreference) {
        self.0.store(preference as u8, Relaxed);
    }

    pub fn get(&self) -> AudioCodingPreference {
        match self.0.load(Relaxed) {
            1 => AudioCodingPreference::Opus,
            2 => AudioCodingPreference::Pcm,
            _ => AudioCodingPreference::Auto,
        }
    }
}

#[derive(Default)]
struct Compression {
    healthy_since: Option<Instant>,
    active: bool,
}
impl Compression {
    fn update(
        &mut self,
        now: Instant,
        bearer: AudioBearer,
        rtt: Option<Duration>,
        pressured: bool,
    ) -> bool {
        if bearer == AudioBearer::Tailscale || pressured || rtt.is_none_or(|rtt| rtt > OPUS_RTT) {
            self.active = true;
            self.healthy_since = None;
        } else if self.active {
            let since = *self.healthy_since.get_or_insert(now);
            self.active = now.duration_since(since) < PCM_RECOVERY;
        }
        self.active
    }

    fn select(
        &mut self,
        preference: AudioCodingPreference,
        now: Instant,
        bearer: AudioBearer,
        rtt: Option<Duration>,
        pressured: bool,
    ) -> bool {
        let auto = self.update(now, bearer, rtt, pressured);
        match preference {
            AudioCodingPreference::Auto => auto,
            AudioCodingPreference::Opus => true,
            AudioCodingPreference::Pcm => false,
        }
    }
}

pub struct AudioWire {
    prefix: AudioPrefix,
    adaptive: Option<AdaptiveAudio>,
    ready: VecDeque<Vec<u8>>,
    pressure_until: Option<Instant>,
    compression: Compression,
    coding: AudioCodingControl,
    fragments: FragmentHistory,
    last_opus: Option<bool>,
    peer_requires_pcm: bool,
    next_feedback: Instant,
}
impl AudioWire {
    pub fn new(
        binding: AudioMediaStreamBinding,
        codec: Option<Box<dyn OpusBlockCodec>>,
    ) -> Result<Self, String> {
        Self::with_hifi(binding, codec, false)
    }

    pub fn with_hifi(
        binding: AudioMediaStreamBinding,
        codec: Option<Box<dyn OpusBlockCodec>>,
        hifi: bool,
    ) -> Result<Self, String> {
        let prefix = AudioPrefix::new(
            binding.session_id,
            binding.route_id,
            binding.stream_id,
            binding.stream_epoch.into(),
        )?;
        let adaptive = codec
            .map(|codec| AdaptiveAudio::with_hifi(binding, codec, hifi))
            .transpose()?;
        Ok(Self {
            prefix,
            adaptive,
            ready: VecDeque::new(),
            pressure_until: None,
            compression: Compression::default(),
            coding: AudioCodingControl::default(),
            fragments: FragmentHistory::default(),
            last_opus: None,
            peer_requires_pcm: false,
            next_feedback: Instant::now(),
        })
    }
    pub fn with_coding_control(mut self, control: AudioCodingControl) -> Self {
        self.coding = control;
        self
    }

    pub fn set_coding_preference(&self, preference: AudioCodingPreference) {
        self.coding.set(preference);
    }

    pub fn coding_preference(&self) -> AudioCodingPreference {
        self.coding.get()
    }

    pub fn last_opus(&self) -> Option<bool> {
        self.last_opus
    }
    pub fn bearer(&self, media: &MediaChannel) -> AudioBearer {
        use capyio_transport::Bearer;
        let path = media.active_path();
        if path.is_some_and(|c| {
            c.bearer == Bearer::Tailscale
                || [c.local, c.remote].iter().any(|addr| {
                    matches!(addr.ip(), std::net::IpAddr::V4(ip)
                        if matches!(ip.octets(), [100, 64..=127, _, _]))
                })
        }) {
            return AudioBearer::Tailscale;
        }
        match path.map(|c| c.bearer) {
            Some(capyio_transport::Bearer::AdbUsb | capyio_transport::Bearer::UsbRndis) => {
                AudioBearer::Usb
            }
            _ if self
                .pressure_until
                .is_some_and(|until| Instant::now() < until)
                || media
                    .active_rtt()
                    .is_some_and(|rtt| rtt > Duration::from_millis(15)) =>
            {
                AudioBearer::Wireless
            }
            _ => AudioBearer::Lan,
        }
    }
    pub fn send(
        &mut self,
        media: &mut MediaChannel,
        fragment: &[u8],
        until: Instant,
    ) -> Result<(), String> {
        if self.adaptive.is_some() && Instant::now() >= self.next_feedback {
            self.next_feedback = Instant::now() + Duration::from_millis(100);
            match media.network_receive(Instant::now() + Duration::from_micros(100)) {
                Ok(v) if v == [3] => {
                    self.pressure_until = Some(Instant::now() + Duration::from_secs(3))
                }
                Ok(v) if v == [4] => self.peer_requires_pcm = true,
                Err(TransportError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {}
                Ok(_) => return Err("invalid audio loss feedback".into()),
                Err(e) => return Err(e.to_string()),
            }
        }
        let now = Instant::now();
        let pressured = self.pressure_until.is_some_and(|until| now < until);
        let preference = self.coding_preference();
        let bearer = self.bearer(media);
        let compress = !self.peer_requires_pcm
            && self
                .compression
                .select(preference, now, bearer, media.active_rtt(), pressured);
        let units = if let Some(a) = self.adaptive.as_mut() {
            a.send(fragment, compress)?
        } else {
            vec![Unit::Pcm(fragment.to_vec())]
        };
        for u in units {
            self.last_opus = Some(matches!(u, Unit::Encoded(_)));
            let bytes = match u {
                Unit::Pcm(p) => self.prefix.compact(&p)?,
                Unit::Encoded(bytes) => bytes,
            };
            if !media
                .send_deadline(&bytes, until)
                .map_err(|e| e.to_string())?
            {
                self.pressure_until = Some(Instant::now() + Duration::from_secs(3));
            }
        }
        Ok(())
    }
    pub fn receive(
        &mut self,
        media: &mut MediaChannel,
        until: Instant,
    ) -> Result<Option<Vec<u8>>, String> {
        if let Some(p) = self.ready.pop_front() {
            return Ok(Some(p));
        }
        let unit = match media.network_receive(until) {
            Ok(v) => v,
            Err(TransportError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                return Ok(None);
            }
            Err(e) => return Err(e.to_string()),
        };
        match unit.first() {
            Some(0 | 1) => self.ready.push_back(self.prefix.restore(&unit)?),
            Some(2) => self.ready.extend(
                self.adaptive
                    .as_mut()
                    .ok_or("unnegotiated Opus packet")?
                    .receive(&unit)?,
            ),
            _ => return Err("invalid audio data record".into()),
        }
        self.last_opus = Some(unit.first() == Some(&2));
        let mut lost = false;
        for packet in &self.ready {
            let f = crate::decode_native_lan_fragment(packet).map_err(|e| e.to_string())?;
            lost |= self
                .fragments
                .observe(f.sequence, f.fragment_index, f.fragment_count);
        }
        if lost {
            self.pressure_until = Some(Instant::now() + Duration::from_secs(3));
        }
        if let Some(codec) = &self.adaptive {
            let fallback = unit.first() == Some(&2) && codec.needs_pcm();
            if (fallback || lost) && Instant::now() >= self.next_feedback {
                let feedback = if fallback { 4 } else { 3 };
                media
                    .send_deadline(&[feedback], Instant::now() + Duration::from_millis(30))
                    .map_err(|e| e.to_string())?;
                self.next_feedback = Instant::now() + Duration::from_millis(500);
            }
        }
        Ok(self.ready.pop_front())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_compresses_overlay_and_preserves_healthy_lan_pcm() {
        let now = Instant::now();
        let mut policy = Compression::default();
        assert!(!policy.select(
            AudioCodingPreference::Auto,
            now,
            AudioBearer::Lan,
            Some(OPUS_RTT),
            false
        ));
        assert!(policy.select(
            AudioCodingPreference::Auto,
            now,
            AudioBearer::Tailscale,
            Some(OPUS_RTT),
            false
        ));
    }

    #[test]
    fn rtt_and_pressure_require_thirty_healthy_seconds_to_recover() {
        let mut policy = Compression::default();
        let now = Instant::now();
        let lan = AudioBearer::Lan;
        assert!(policy.update(now, lan, Some(OPUS_RTT + Duration::from_micros(1)), false));
        assert!(policy.update(now, lan, Some(OPUS_RTT), false));
        let pressure = now + Duration::from_secs(2);
        assert!(policy.update(pressure, lan, None, true));
        let recovery = pressure + Duration::from_secs(3);
        assert!(policy.update(recovery, lan, Some(OPUS_RTT), false));
        assert!(policy.update(
            recovery + Duration::from_millis(29_999),
            lan,
            Some(OPUS_RTT),
            false
        ));
        assert!(!policy.update(
            recovery + Duration::from_secs(30),
            lan,
            Some(OPUS_RTT),
            false
        ));
    }

    #[test]
    fn manual_preference_overrides_link_policy() {
        let mut policy = Compression::default();
        let now = Instant::now();
        assert!(policy.select(
            AudioCodingPreference::Opus,
            now,
            AudioBearer::Lan,
            Some(OPUS_RTT),
            false
        ));
        assert!(!policy.select(
            AudioCodingPreference::Pcm,
            now,
            AudioBearer::Tailscale,
            None,
            true
        ));
    }

    #[test]
    fn partial_pcm_loss_feedback_tolerates_two_packets_of_reordering() {
        let mut h = FragmentHistory::default();
        for (seq, part) in [
            (8, 1),
            (9, 0),
            (10, 0),
            (8, 0),
            (9, 1),
            (11, 0),
            (11, 1),
            (12, 0),
        ] {
            assert!(!h.observe(seq, part, 2));
        }
        // The second fragment of packet 10 never arrived.
        assert!(h.observe(13, 0, 2));
        assert!(!h.observe(10, 1, 2));
        assert!(h.observe(2000, 0, 1));
    }
}
