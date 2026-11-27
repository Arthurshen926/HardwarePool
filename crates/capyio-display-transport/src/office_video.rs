//! A complete Annex-B access unit on an epoch-bound, ordered CDP1 media stream.
//! An independently decodable initial picture includes the codec parameter sets.
use capyio_transport::{Error, MediaChannel};
use std::time::Instant;

const MAGIC: &[u8; 4] = b"CDV1";
const HEADER: usize = 18;
const UNIT: usize = 1144;
const MAX_ACCESS_UNIT: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OfficeCodec {
    Avc,
    Hevc,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OfficePicture {
    pub codec: OfficeCodec,
    pub key: bool,
    pub presentation_us: u64,
    pub annex_b: Vec<u8>,
}
impl OfficePicture {
    fn header(&self) -> Result<[u8; HEADER], Error> {
        if self.annex_b.len() > MAX_ACCESS_UNIT
            || !has_start_code(&self.annex_b)
            || self.presentation_us > i64::MAX as u64
        {
            return Err(Error::Invalid);
        }
        let mut b = [0; HEADER];
        b[..4].copy_from_slice(MAGIC);
        b[4] = match self.codec {
            OfficeCodec::Avc => 1,
            OfficeCodec::Hevc => 2,
        };
        b[5] = u8::from(self.key);
        b[6..14].copy_from_slice(&self.presentation_us.to_be_bytes());
        b[14..].copy_from_slice(&(self.annex_b.len() as u32).to_be_bytes());
        Ok(b)
    }
    /// A partial send or receive terminates this binding. Resuming requires a new stream.
    pub fn send(&self, channel: &mut MediaChannel, deadline: Instant) -> Result<(), Error> {
        let header = self.header()?;
        channel.send_batch(
            std::iter::once(header.as_slice()).chain(self.annex_b.chunks(UNIT)),
            deadline,
        )
    }
    pub fn receive(
        channel: &mut MediaChannel,
        codec: OfficeCodec,
        deadline: Instant,
    ) -> Result<Self, Error> {
        let header = channel.network_receive(deadline)?;
        if header.len() != HEADER
            || &header[..4] != MAGIC
            || header[5] > 1
            || !matches!(
                (header[4], codec),
                (1, OfficeCodec::Avc) | (2, OfficeCodec::Hevc)
            )
        {
            return Err(Error::Invalid);
        }
        let len = u32::from_be_bytes(header[14..].try_into().unwrap()) as usize;
        let presentation_us = u64::from_be_bytes(header[6..14].try_into().unwrap());
        if !(4..=MAX_ACCESS_UNIT).contains(&len) || presentation_us > i64::MAX as u64 {
            return Err(Error::Invalid);
        }
        // A short idle poll keeps the presentation loop responsive. Once a header
        // starts a picture, allow its bounded fragments to arrive as a single record.
        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        let mut annex_b = Vec::with_capacity(len);
        while annex_b.len() < len {
            let piece = channel.network_receive(deadline).map_err(|e| match e {
                Error::Io(ref ioe) if ioe.kind() == std::io::ErrorKind::TimedOut => Error::Expired,
                error => error,
            })?;
            if piece.len() != (len - annex_b.len()).min(UNIT) {
                return Err(Error::Invalid);
            }
            annex_b.extend_from_slice(&piece);
        }
        if !has_start_code(&annex_b) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            codec,
            key: header[5] == 1,
            presentation_us,
            annex_b,
        })
    }
}
fn has_start_code(bytes: &[u8]) -> bool {
    bytes
        .strip_prefix(&[0, 0, 0, 1])
        .or_else(|| bytes.strip_prefix(&[0, 0, 1]))
        .is_some_and(|nal| !nal.is_empty())
}
