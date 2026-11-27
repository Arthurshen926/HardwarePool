//! A snapshot preserves alternative representations of the same clipboard item.
//! Send its header first. A receiver with the same digest can skip the body.
use sha2::{Digest, Sha256};

pub const LIMIT: usize = 16 * 1024 * 1024;
pub const CHUNK: usize = 1100;
pub type ContentId = [u8; 32];

#[derive(Default, Debug, PartialEq, Eq)]
pub struct Clipboard {
    pub text: Option<String>,
    pub html: Option<String>,
    pub png: Option<Vec<u8>>,
}
impl Clipboard {
    pub fn encode(&self) -> Result<Vec<u8>, &'static str> {
        let fields = [
            self.text.as_deref().map(str::as_bytes),
            self.html.as_deref().map(str::as_bytes),
            self.png.as_deref(),
        ];
        let length = fields
            .iter()
            .flatten()
            .try_fold(12usize, |n, b| n.checked_add(b.len()))
            .filter(|&n| n <= LIMIT)
            .ok_or("clipboard exceeds limit")?;
        if fields.iter().all(Option::is_none) {
            return Err("no supported format");
        }
        let mut out = Vec::with_capacity(length);
        for f in fields {
            out.extend_from_slice(&f.map_or(u32::MAX, |b| b.len() as u32).to_be_bytes());
        }
        for f in fields.into_iter().flatten() {
            out.extend_from_slice(f);
        }
        Ok(out)
    }
    pub fn decode(bytes: &[u8]) -> Result<Self, &'static str> {
        if !(12..=LIMIT).contains(&bytes.len()) {
            return Err("invalid clipboard size");
        }
        let mut body = &bytes[12..];
        let mut fields = [None; 3];
        for (slot, length) in fields.iter_mut().zip(bytes[..12].chunks_exact(4)) {
            let len = u32::from_be_bytes(length.try_into().unwrap());
            if len != u32::MAX {
                let (item, rest) = body
                    .split_at_checked(len as usize)
                    .ok_or("truncated clipboard")?;
                *slot = Some(item);
                body = rest;
            }
        }
        if !body.is_empty() || fields.iter().all(Option::is_none) {
            return Err("invalid clipboard layout");
        }
        let text = |b: Option<&[u8]>| {
            b.map(|v| std::str::from_utf8(v).map(str::to_owned))
                .transpose()
                .map_err(|_| "invalid UTF-8")
        };
        if let Some(png) = fields[2] {
            crate::image::validate_png(png)?;
        }
        Ok(Self {
            text: text(fields[0])?,
            html: text(fields[1])?,
            png: fields[2].map(Vec::from),
        })
    }
}
pub fn digest(bytes: &[u8]) -> ContentId {
    Sha256::digest(bytes).into()
}

pub struct Incoming {
    id: ContentId,
    size: usize,
    bytes: Vec<u8>,
}
impl Incoming {
    pub fn offer(
        id: ContentId,
        size: u32,
        current: Option<ContentId>,
    ) -> Result<Option<Self>, &'static str> {
        let size = size as usize;
        if !(12..=LIMIT).contains(&size) {
            return Err("invalid clipboard size");
        }
        Ok((Some(id) != current).then(|| Self {
            id,
            size,
            bytes: Vec::new(),
        }))
    }
    pub fn push(&mut self, chunk: &[u8]) -> Result<bool, &'static str> {
        if chunk.is_empty() || chunk.len() > CHUNK || chunk.len() > self.size - self.bytes.len() {
            return Err("invalid clipboard chunk");
        }
        self.bytes
            .try_reserve_exact(if self.bytes.is_empty() {
                self.size
            } else {
                chunk.len()
            })
            .map_err(|_| "clipboard allocation failed")?;
        self.bytes.extend_from_slice(chunk);
        Ok(self.bytes.len() == self.size)
    }
    pub fn finish(self) -> Result<Clipboard, &'static str> {
        if self.bytes.len() != self.size || digest(&self.bytes) != self.id {
            return Err("clipboard digest mismatch");
        }
        Clipboard::decode(&self.bytes)
    }
}
