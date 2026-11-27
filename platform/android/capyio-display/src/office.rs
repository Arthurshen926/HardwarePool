//! Independently polled, already-authorized CDP1 decoder and overlay inputs.
use capyio_display_transport::{
    cursor::{CursorOverlay, ShapeId},
    office_video::{OfficeCodec, OfficePicture},
};
use capyio_transport::{Error, MediaChannel};
use std::time::{Duration, Instant};

pub fn video(
    channel: &mut MediaChannel,
    codec: OfficeCodec,
    deadline: Instant,
) -> Result<Vec<u8>, Error> {
    let p = match OfficePicture::receive(channel, codec, deadline) {
        Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => return Ok(vec![]),
        r => r?,
    };
    let mut result = Vec::with_capacity(9 + p.annex_b.len());
    result.push(u8::from(p.key));
    result.extend(p.presentation_us.to_be_bytes());
    result.extend(p.annex_b);
    Ok(result)
}

pub struct PointerInput {
    channel: MediaChannel,
    overlay: CursorOverlay,
    published: Option<ShapeId>,
    refresh_at: Option<Instant>,
    replay_cursor: bool,
}
impl PointerInput {
    pub fn new(channel: MediaChannel) -> Self {
        Self {
            channel,
            overlay: Default::default(),
            published: None,
            refresh_at: None,
            replay_cursor: false,
        }
    }
    pub fn reset_renderer(&mut self) {
        self.published = None;
        self.refresh_at = Some(Instant::now());
        self.replay_cursor = true;
    }
    pub fn presented(&mut self) {
        self.refresh_at = None;
    }
    pub fn poll(&mut self, deadline: Instant) -> Result<Vec<u8>, Error> {
        if self.refresh_at.is_some_and(|at| Instant::now() >= at) {
            self.channel
                .send_deadline(&[4], Instant::now() + Duration::from_millis(30))?;
            self.refresh_at = Some(Instant::now() + Duration::from_millis(500));
        }
        let snapshot = if std::mem::take(&mut self.replay_cursor) {
            self.overlay.current()
        } else {
            let unit = match self.channel.network_receive(deadline) {
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => return Ok(vec![]),
                r => r?,
            };
            let update = self.overlay.update(&unit)?;
            if let Some((pos, _)) = update {
                self.channel.send_deadline(
                    &pos.acknowledgement(),
                    Instant::now() + Duration::from_millis(30),
                )?;
            }
            update
        };
        let Some((pos, shape)) = snapshot else {
            return Ok(vec![]);
        };
        let mut result = pos.packet().to_vec();
        if let Some(shape) = shape
            && self.published != Some(shape.id())
        {
            result.extend(shape.encoded());
            self.published = Some(shape.id());
        }
        Ok(result)
    }
}
