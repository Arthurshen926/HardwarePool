//! CDP1-only optional Opus record. The bound platform adapters continue to consume CPYA/PCM.
use crate::{
    NativeLanReassembler, NativeLanReassemblyOutcome, encode_native_lan_fragment,
    native_lan_fragment_count,
};
use capyio_audio::{AudioMediaPacket, AudioMediaStreamBinding, codec::OpusBlockCodec};

const OPUS: u8 = 2;
const LEGACY_MAX_ACCESS: usize = 480;
const MAX_ACCESS: usize = 960;
// CDP adds an 8-byte logical sequence, a 32-byte record header and a 16-byte tag.
const CDP_OVERHEAD: usize = 56;
const MAX_BODY: usize = 1120 - CDP_OVERHEAD;
#[cfg(feature = "cdp")]
const _: () = assert!(CDP_OVERHEAD == capyio_transport::OVERHEAD + size_of::<u64>());
const HEADER: usize = 35;
pub enum Unit {
    Pcm(Vec<u8>),
    Encoded(Vec<u8>),
}
pub struct AdaptiveAudio {
    binding: AudioMediaStreamBinding,
    codec: Box<dyn OpusBlockCodec>,
    max_access: usize,
    assembly: NativeLanReassembler,
    pending: Option<AudioMediaPacket>,
    previous: Vec<u8>,
    encode_failed: bool,
    consecutive_decode_failures: u8,
    last_decoded: Option<u64>,
}
impl AdaptiveAudio {
    pub fn new(
        binding: AudioMediaStreamBinding,
        codec: Box<dyn OpusBlockCodec>,
    ) -> Result<Self, String> {
        Self::with_hifi(binding, codec, false)
    }
    pub fn with_hifi(
        binding: AudioMediaStreamBinding,
        codec: Box<dyn OpusBlockCodec>,
        hifi: bool,
    ) -> Result<Self, String> {
        let assembly = NativeLanReassembler::new(binding.clone(), 8).map_err(|e| e.to_string())?;
        Ok(Self {
            assembly,
            binding,
            codec,
            max_access: if hifi { MAX_ACCESS } else { LEGACY_MAX_ACCESS },
            pending: None,
            previous: Vec::new(),
            encode_failed: false,
            consecutive_decode_failures: 0,
            last_decoded: None,
        })
    }
    pub fn needs_pcm(&self) -> bool {
        self.consecutive_decode_failures >= 3
    }
    fn fragments(&self, packet: &AudioMediaPacket) -> Result<Vec<Vec<u8>>, String> {
        let mut parts = Vec::new();
        for i in 0..native_lan_fragment_count(packet.payload.len()).map_err(|e| e.to_string())? {
            let mut wire = vec![0; 1200];
            let n = encode_native_lan_fragment(&self.binding, packet, i, &mut wire)
                .map_err(|e| e.to_string())?;
            wire.truncate(n);
            parts.push(wire);
        }
        Ok(parts)
    }
    fn pcm(&self, p: &AudioMediaPacket) -> Result<Vec<Unit>, String> {
        Ok(self.fragments(p)?.into_iter().map(Unit::Pcm).collect())
    }
    pub fn send(&mut self, fragment: &[u8], compressed: bool) -> Result<Vec<Unit>, String> {
        let NativeLanReassemblyOutcome::Complete(packet) = self
            .assembly
            .push_datagram(fragment)
            .map_err(|e| e.to_string())?
        else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        if !compressed || self.encode_failed || packet.sample_count != 480 {
            self.previous.clear();
            if let Some(first) = self.pending.take() {
                out.extend(self.pcm(&first)?);
            }
            out.extend(self.pcm(&packet)?);
            return Ok(out);
        }
        let Some(first) = self.pending.take() else {
            self.pending = Some(packet);
            return Ok(out);
        };
        if packet.discontinuity
            || first.first_sample_index.checked_add(480) != Some(packet.first_sample_index)
            || first.sequence.checked_add(1) != Some(packet.sequence)
        {
            self.previous.clear();
            self.pending = Some(packet);
            return self.pcm(&first);
        }
        let mut pcm = first.payload.clone();
        pcm.extend_from_slice(&packet.payload);
        let mut encoded = [0; MAX_ACCESS];
        let size = self.codec.transform(
            &pcm,
            &mut encoded[..self.max_access],
            first.source_timestamp_micros,
        );
        let Some(n) = size.filter(|n| (1..=self.max_access).contains(n)) else {
            self.encode_failed = true;
            self.previous.clear();
            out.extend(self.pcm(&first)?);
            out.extend(self.pcm(&packet)?);
            return Ok(out);
        };
        let mut record = Vec::with_capacity(HEADER + n);
        for v in [
            first.sequence,
            first.first_sample_index,
            first.source_timestamp_micros,
            packet.source_timestamp_micros,
        ] {
            record.extend_from_slice(&v.to_be_bytes());
        }
        record.push(u8::from(first.discontinuity));
        record.extend_from_slice(&(n as u16).to_be_bytes());
        record.extend_from_slice(&encoded[..n]);
        let mut body = vec![OPUS];
        body.extend_from_slice(&record);
        if body.len() + self.previous.len() <= MAX_BODY
            && let Ok((prev, _)) = split(&self.previous)
            && prev.index.checked_add(960) == Some(first.first_sample_index)
            && prev.seq.checked_add(2) == Some(first.sequence)
            && !first.discontinuity
        {
            body.extend_from_slice(&self.previous);
        }
        self.previous = record;
        Ok(vec![Unit::Encoded(body)])
    }
    pub fn receive(&mut self, unit: &[u8]) -> Result<Vec<Vec<u8>>, String> {
        if unit.first() != Some(&OPUS) {
            return Err("unknown encoded audio record".into());
        }
        if unit.len() > MAX_BODY {
            return Err("encoded audio record exceeds the datagram budget".into());
        }
        let (now, rest) = split(&unit[1..])?;
        if now.audio.len() > self.max_access {
            return Err("Opus access unit exceeds the negotiated size".into());
        }
        let mut parts = Vec::new();
        if !rest.is_empty() {
            let (previous, tail) = split(rest)?;
            if previous.audio.len() > self.max_access
                || !tail.is_empty()
                || previous.index.checked_add(960) != Some(now.index)
                || previous.seq.checked_add(2) != Some(now.seq)
            {
                return Err("invalid redundant Opus block".into());
            }
            self.decode(previous, &mut parts)?;
        }
        self.decode(now, &mut parts)?;
        Ok(parts)
    }
    fn decode(&mut self, r: Record<'_>, out: &mut Vec<Vec<u8>>) -> Result<(), String> {
        if self.last_decoded.is_some_and(|last| r.index <= last) {
            return Ok(());
        }
        let bytes = usize::from(self.binding.selected_spec.format.channels) * 2 * 480;
        let mut pcm = [0; 3840];
        if self.codec.transform(r.audio, &mut pcm, r.time) != Some(2 * bytes) {
            self.consecutive_decode_failures = self.consecutive_decode_failures.saturating_add(1);
            return Ok(());
        }
        self.consecutive_decode_failures = 0;
        for (i, payload) in pcm[..2 * bytes].chunks_exact(bytes).enumerate() {
            let p = AudioMediaPacket {
                stream_id: self.binding.stream_id,
                stream_epoch: self.binding.stream_epoch,
                sequence: r.seq.checked_add(i as u64).ok_or("sequence overflow")?,
                first_sample_index: r
                    .index
                    .checked_add(i as u64 * 480)
                    .ok_or("sample index overflow")?,
                source_timestamp_micros: if i == 0 { r.time } else { r.second },
                sample_count: 480,
                discontinuity: i == 0 && r.discontinuity,
                payload: payload.to_vec(),
            };
            out.extend(self.fragments(&p)?);
        }
        self.last_decoded = Some(r.index);
        Ok(())
    }
}
struct Record<'a> {
    seq: u64,
    index: u64,
    time: u64,
    second: u64,
    discontinuity: bool,
    audio: &'a [u8],
}
fn split(input: &[u8]) -> Result<(Record<'_>, &[u8]), String> {
    if input.len() < HEADER || input[32] > 1 {
        return Err("invalid Opus header".into());
    }
    let size = u16::from_be_bytes([input[33], input[34]]) as usize;
    if !(1..=MAX_ACCESS).contains(&size) || input.len() < HEADER + size {
        return Err("invalid Opus payload size".into());
    }
    let u = |offset: usize| u64::from_be_bytes(input[offset..offset + 8].try_into().unwrap());
    Ok((
        Record {
            seq: u(0),
            index: u(8),
            time: u(16),
            second: u(24),
            discontinuity: input[32] != 0,
            audio: &input[HEADER..HEADER + size],
        },
        &input[HEADER + size..],
    ))
}
