//! Per-route controls for the virtual speaker and microphone bridge.
use super::*;
use capyio_native_audio_lan::cdp::{AudioCodingControl, AudioCodingPreference};
use capyio_windows_audio_hub::EndpointFlow;
use capyio_windows_service::AudioRouteDirection as Direction;
use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Status {
    gain: f32,
    muted: bool,
    peak: f32,
    rms: f32,
    quality: Option<String>,
    default_output: bool,
    default_input: bool,
    coding_mode: &'static str,
    listen: bool,
    error: Option<String>,
}
struct State {
    ended: bool,
    default: Option<DefaultEndpoint>,
    monitor: Option<Ingress>,
    error: Option<String>,
}
pub(crate) struct Controls {
    direction: Direction,
    peer: NodeId,
    id: RouteId,
    gain: AtomicU32,
    muted: AtomicBool,
    peak: AtomicU32,
    rms: AtomicU32,
    quality: AtomicU32,
    pub coding: AudioCodingControl,
    state: Mutex<State>,
}
static ROUTES: Mutex<BTreeMap<RouteId, std::sync::Weak<Controls>>> = Mutex::new(BTreeMap::new());
pub(crate) struct Registration(pub Arc<Controls>);
impl Drop for Registration {
    fn drop(&mut self) {
        if let Ok(mut routes) = ROUTES.lock() {
            routes.remove(&self.0.id);
        }
        if let Ok(mut state) = self.0.state.lock() {
            state.ended = true;
            state.default.take();
            state.monitor.take();
        }
    }
}
impl Registration {
    pub fn new(id: RouteId, peer: NodeId, direction: Direction) -> Result<Self, String> {
        let controls = Arc::new(Controls {
            direction,
            peer,
            id,
            gain: 1f32.to_bits().into(),
            muted: false.into(),
            peak: 0.into(),
            rms: 0.into(),
            quality: 0.into(),
            coding: AudioCodingControl::default(),
            state: Mutex::new(State {
                ended: false,
                default: None,
                monitor: None,
                error: None,
            }),
        });
        ROUTES
            .lock()
            .map_err(|_| "audio registry unavailable")?
            .insert(id, Arc::downgrade(&controls));
        Ok(Self(controls))
    }
}
fn lookup(id: RouteId) -> Result<Arc<Controls>, String> {
    ROUTES
        .lock()
        .map_err(|_| "audio registry unavailable")?
        .get(&id)
        .and_then(|c| c.upgrade())
        .ok_or("音频路由已结束".into())
}
pub(crate) fn status(id: RouteId) -> Result<Option<Status>, String> {
    let Ok(c) = lookup(id) else { return Ok(None) };
    let s = c.state.lock().map_err(|_| "audio control unavailable")?;
    let q = c.quality.load(Relaxed);
    Ok(Some(Status {
        gain: f32::from_bits(c.gain.load(Relaxed)),
        muted: c.muted.load(Relaxed),
        peak: f32::from_bits(c.peak.load(Relaxed)),
        rms: f32::from_bits(c.rms.load(Relaxed)),
        quality: match q {
            0 => None,
            1 => Some("无损 PCM 48kHz".into()),
            64 => Some("Opus 64 kbps".into()),
            n => Some(format!("Hi-Fi Opus {} kbps", n)),
        },
        default_output: c.direction == Direction::Speaker && s.default.is_some(),
        default_input: c.direction == Direction::Microphone && s.default.is_some(),
        coding_mode: c.coding.get().as_str(),
        listen: s.monitor.is_some(),
        error: s.error.clone(),
    }))
}
#[derive(Default, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Change {
    pub gain: Option<f32>,
    pub muted: Option<bool>,
    pub default_output: Option<bool>,
    pub default_input: Option<bool>,
    pub listen: Option<bool>,
    pub coding_mode: Option<String>,
}

pub(crate) fn change(id: RouteId, change: Change) -> Result<(), String> {
    let Change {
        gain,
        muted,
        default_output,
        default_input,
        listen,
        coding_mode,
    } = change;
    let preference = coding_mode
        .as_deref()
        .map(str::parse::<AudioCodingPreference>)
        .transpose()?;
    let c = lookup(id)?;
    let mut s = c.state.lock().map_err(|_| "audio control unavailable")?;
    if s.ended {
        return Err("音频路由已结束".into());
    }
    if default_output.is_some() && c.direction != Direction::Speaker {
        return Err("仅扬声器支持默认输出".into());
    }
    if default_input.is_some() && c.direction != Direction::Microphone {
        return Err("仅麦克风支持默认输入".into());
    }
    if preference.is_some() && c.direction != Direction::Speaker {
        return Err("仅扬声器支持编码模式".into());
    }
    if listen.is_some() && c.direction != Direction::Microphone {
        return Err("仅麦克风支持监听".into());
    }
    if gain.is_some_and(|g| !(0.0..=2.0).contains(&g)) {
        return Err("音量超出范围".into());
    }
    if let Some(value) = default_output.or(default_input) {
        if value && s.default.is_none() {
            let flow = if c.direction == Direction::Speaker {
                EndpointFlow::Render
            } else {
                EndpointFlow::Capture
            };
            s.default = Some(DefaultEndpoint::activate(flow)?);
        }
        if !value && let Some(guard) = s.default.as_mut() {
            guard.restore()?;
            s.default.take();
        }
    }
    if let Some(value) = listen {
        if value && s.monitor.is_none() {
            // Starts silent. The worker supplies frames and extends the deadline only under a live grant.
            s.monitor = Some(Ingress::new(
                id,
                c.peer,
                "麦克风监听".into(),
                AudioBearer::Lan,
                unix_now_ms()? + 2000,
                Arc::default(),
            )?);
        }
        if !value {
            s.monitor.take();
        }
    }
    if let Some(g) = gain {
        c.gain.store(g.to_bits(), Relaxed);
    }
    if let Some(m) = muted {
        c.muted.store(m, Relaxed);
    }
    if let Some(preference) = preference {
        c.coding.set(preference);
    }
    s.error = None;
    Ok(())
}
impl Controls {
    pub fn quality(&self, opus: Option<bool>, kbps: u32) {
        if let Some(opus) = opus {
            self.quality.store(if opus { kbps } else { 1 }, Relaxed);
        }
    }
    pub fn samples(
        &self,
        fragment: &mut [u8],
        channels: usize,
        until: Instant,
        bearer: AudioBearer,
    ) -> Result<(), String> {
        use capyio_native_audio_lan::{NATIVE_LAN_HEADER_BYTES, decode_native_lan_fragment};
        let f = decode_native_lan_fragment(fragment).map_err(|e| e.to_string())?;
        if f.route_id != self.id
            || !(1..=2).contains(&channels)
            || !f.payload.len().is_multiple_of(channels * 2)
            || !f.fragment_offset.is_multiple_of(channels * 2)
        {
            return Err("invalid PCM fragment".into());
        }
        let first = f
            .first_sample_index
            .checked_add((f.fragment_offset / (channels * 2)) as u64)
            .ok_or("PCM sample index overflow")?;
        let bytes = &mut fragment[NATIVE_LAN_HEADER_BYTES..];
        let gain = if self.muted.load(Relaxed) {
            0.0
        } else {
            f32::from_bits(self.gain.load(Relaxed))
        };
        let mut peak = 0.0f32;
        let mut sum = 0.0;
        for b in bytes.chunks_exact_mut(2) {
            let value = (f32::from(i16::from_le_bytes([b[0], b[1]])) * gain).round() as i16;
            if gain != 1.0 {
                b.copy_from_slice(&value.to_le_bytes());
            }
            let level = f32::from(value) / 32768.0;
            sum += level * level;
            peak = peak.max(level.abs());
        }
        self.peak.store(peak.to_bits(), Relaxed);
        self.rms.store(
            (sum / (bytes.len() / 2).max(1) as f32).sqrt().to_bits(),
            Relaxed,
        );
        if self.direction == Direction::Microphone
            && let Ok(mut s) = self.state.try_lock()
            && let Some(input) = s.monitor.as_mut()
        {
            if !input.live() {
                s.monitor = None;
                s.error = Some("本机监听输出已断开".into());
                return Ok(());
            }
            let mut samples =
                [[0.0; 2]; capyio_native_audio_lan::MAX_NATIVE_LAN_FRAGMENT_PAYLOAD_BYTES / 2];
            let count = bytes.len() / (2 * channels);
            for (out, b) in samples.iter_mut().zip(bytes.chunks_exact(2 * channels)) {
                let sample =
                    |offset| f32::from(i16::from_le_bytes([b[offset], b[offset + 1]])) / 32768.0;
                *out = [sample(0), sample(2 * (channels - 1))];
            }
            input.deadline.store(
                unix_now_ms()? + until.saturating_duration_since(Instant::now()).as_millis() as u64,
                Ordering::Release,
            );
            input.input.set_bearer(bearer);
            input.input.push(
                first,
                &samples[..count],
                input.clock.load(Ordering::Acquire),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn virtual_endpoint_start_intent_selects_only_the_requested_flow() {
        for (json, input, output) in [
            (
                r#"{"mode":"virtual_input","default_input":true}"#,
                Some(true),
                None,
            ),
            (
                r#"{"mode":"virtual","default_output":true}"#,
                None,
                Some(true),
            ),
            (
                r#"{"mode":"virtual_input","default_input":false}"#,
                None,
                None,
            ),
            (r#"{"mode":"virtual","default_output":false}"#, None, None),
        ] {
            let source: Source = serde_json::from_str(json).unwrap();
            assert!(source.is_virtual());
            assert!(source.capture().is_none());
            let change = source.start_defaults().unwrap_or_default();
            assert_eq!(
                (change.default_input, change.default_output),
                (input, output)
            );
        }
    }

    #[test]
    fn coding_mode_changes_the_live_shared_preference() {
        let id = RouteId::new();
        let registration = Registration::new(id, NodeId::new(), Direction::Speaker).unwrap();
        let wire_control = registration.0.coding.clone();
        assert_eq!(wire_control.get(), AudioCodingPreference::Auto);
        change(
            id,
            Change {
                coding_mode: Some("opus".into()),
                ..Change::default()
            },
        )
        .unwrap();
        assert_eq!(wire_control.get(), AudioCodingPreference::Opus);
        assert_eq!(status(id).unwrap().unwrap().coding_mode, "opus");
        assert!(
            change(
                id,
                Change {
                    coding_mode: Some("aac".into()),
                    ..Change::default()
                }
            )
            .is_err()
        );
        assert_eq!(wire_control.get(), AudioCodingPreference::Opus);
        assert!(
            change(
                id,
                Change {
                    default_input: Some(true),
                    ..Change::default()
                }
            )
            .is_err()
        );
    }

    #[test]
    fn virtual_controls_follow_one_live_route_and_validate_before_applying() {
        let id = RouteId::new();
        let registration = Registration::new(id, NodeId::new(), Direction::Speaker).unwrap();
        change(
            id,
            Change {
                gain: Some(0.5),
                muted: Some(true),
                ..Change::default()
            },
        )
        .unwrap();
        registration.0.quality(Some(true), 256);
        let applied = status(id).unwrap().unwrap();
        assert_eq!(applied.gain, 0.5);
        assert!(applied.muted);
        assert_eq!(applied.quality.as_deref(), Some("Hi-Fi Opus 256 kbps"));
        assert!(
            change(
                id,
                Change {
                    gain: Some(1.0),
                    muted: Some(false),
                    listen: Some(true),
                    ..Change::default()
                }
            )
            .is_err()
        );
        assert!(status(id).unwrap().unwrap().muted);
        registration.0.quality(Some(false), 256);
        assert_eq!(
            status(id).unwrap().unwrap().quality.as_deref(),
            Some("无损 PCM 48kHz")
        );
        drop(registration);
        assert!(status(id).unwrap().is_none());
        assert!(
            change(
                id,
                Change {
                    muted: Some(false),
                    ..Change::default()
                }
            )
            .is_err()
        );
    }
}
