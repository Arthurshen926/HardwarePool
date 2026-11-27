//! One clipboard direction per authenticated OrderedReliable binding.
use crate::clipboard::{CHUNK, Clipboard, ContentId, Incoming, digest};
use capyio_transport::MediaChannel;
use std::time::{Duration, Instant};

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(3)
}
/// Header, skip/request, bounded body and completion receipt. Only a successful
/// platform write permits the receiver to acknowledge the digest.
pub fn send(
    channel: &mut MediaChannel,
    item: &Clipboard,
    allowed: impl Fn() -> bool,
) -> Result<(), String> {
    if !allowed() {
        return Err("clipboard route inactive".into());
    }
    let bytes = item.encode()?;
    let id = digest(&bytes);
    let mut header = Vec::from(id);
    header.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    channel
        .network_send(&header, deadline())
        .map_err(|e| e.to_string())?;
    match channel
        .network_receive(deadline())
        .map_err(|e| e.to_string())?
        .as_slice()
    {
        [0] => return Ok(()),
        [1] => {}
        _ => return Err("invalid clipboard reply".into()),
    }
    for batch in bytes.chunks(CHUNK * 32) {
        if !allowed() {
            return Err("clipboard route inactive".into());
        }
        channel
            .send_batch(batch.chunks(CHUNK), deadline())
            .map_err(|e| e.to_string())?;
    }
    if channel
        .network_receive(deadline())
        .map_err(|e| e.to_string())?
        != id
    {
        return Err("clipboard write unconfirmed".into());
    }
    Ok(())
}
pub fn receive(
    channel: &mut MediaChannel,
    header: &[u8],
    current: Option<ContentId>,
    allowed: impl Fn() -> bool,
    apply: impl FnOnce(Clipboard) -> Result<(), String>,
) -> Result<ContentId, String> {
    if header.len() != 36 || !allowed() {
        return Err("unavailable clipboard offer".into());
    }
    let id = header[..32].try_into().unwrap();
    let size = u32::from_be_bytes(header[32..].try_into().unwrap());
    let pending = Incoming::offer(id, size, current)?;
    channel
        .network_send(&[u8::from(pending.is_some())], deadline())
        .map_err(|e| e.to_string())?;
    if let Some(mut item) = pending {
        loop {
            if !allowed() {
                return Err("clipboard route inactive".into());
            }
            let unit = channel
                .network_receive(deadline())
                .map_err(|e| e.to_string())?;
            if item.push(&unit)? {
                break;
            }
        }
        let complete = item.finish()?;
        if !allowed() {
            return Err("clipboard route inactive".into());
        }
        apply(complete)?;
        channel
            .network_send(&id, deadline())
            .map_err(|e| e.to_string())?;
    }
    channel.flush(deadline()).map_err(|e| e.to_string())?;
    Ok(id)
}
