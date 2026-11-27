//! Platform codecs operate on worker threads; each object belongs to one stream direction.
pub trait OpusBlockCodec {
    /// Transform one 20-ms access unit into caller-supplied storage. Failure makes PCM fallback
    /// explicit. Encoders receive interleaved S16LE; decoders must produce 960 frames at 48 kHz.
    fn transform(&mut self, input: &[u8], output: &mut [u8], pts_us: u64) -> Option<usize>;
}
