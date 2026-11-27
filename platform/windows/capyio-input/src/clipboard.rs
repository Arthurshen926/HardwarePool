//! Read or replace a single interactive desktop clipboard snapshot on demand.
use capyio_edge_kvm::{
    clipboard::{Clipboard, LIMIT},
    image,
};
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Foundation::{GlobalFree, HWND},
    System::{DataExchange::*, Memory::*},
    UI::WindowsAndMessaging::*,
};

pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

struct Open(HWND);
impl Open {
    fn acquire() -> Result<Self, &'static str> {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        if hwnd.is_null() {
            return Err("clipboard owner window unavailable");
        }
        if unsafe { OpenClipboard(hwnd) } == 0 {
            unsafe { DestroyWindow(hwnd) };
            return Err("clipboard busy");
        }
        Ok(Self(hwnd))
    }
    fn read(&self, format: u32, limit: usize) -> Result<Option<Vec<u8>>, &'static str> {
        if unsafe { IsClipboardFormatAvailable(format) } == 0 {
            return Ok(None);
        }
        let handle = unsafe { GetClipboardData(format) };
        let size = unsafe { GlobalSize(handle) };
        if handle.is_null() || size == 0 || size > limit {
            return Err("clipboard format exceeds bound or unavailable");
        }
        let data = unsafe { GlobalLock(handle) };
        if data.is_null() {
            return Err("clipboard handle unavailable");
        }
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), size) }.to_vec();
        unsafe { GlobalUnlock(handle) };
        Ok(Some(bytes))
    }
}
impl Drop for Open {
    fn drop(&mut self) {
        unsafe {
            CloseClipboard();
            DestroyWindow(self.0);
        }
    }
}
fn format(name: &[u8]) -> Result<u32, &'static str> {
    let id = unsafe { RegisterClipboardFormatA(name.as_ptr()) };
    if id == 0 {
        Err("clipboard registration failed")
    } else {
        Ok(id)
    }
}
fn fragment(data: &[u8]) -> Result<&str, &'static str> {
    let header = &data[..data.len().min(4096)];
    let offset = |field: &[u8]| -> Option<usize> {
        let pos = header.windows(field.len()).position(|b| b == field)? + field.len();
        let s = &header[pos..];
        let end = s.iter().position(|b| !b.is_ascii_digit())?;
        std::str::from_utf8(&s[..end]).ok()?.parse().ok()
    };
    let range = offset(b"StartFragment:")
        .zip(offset(b"EndFragment:"))
        .and_then(|(a, b)| data.get(a..b))
        .ok_or("invalid HTML clipboard offsets")?;
    std::str::from_utf8(range).map_err(|_| "invalid HTML encoding")
}
pub fn read() -> Result<Clipboard, &'static str> {
    let (text, html, png, dib) = {
        let open = Open::acquire()?;
        let text = open.read(13, LIMIT * 2 + 2)?;
        let html = open.read(format(b"HTML Format\0")?, LIMIT)?;
        let png = open.read(format(b"PNG\0")?, LIMIT)?;
        let dib = if png.is_none() {
            match open.read(17, image::DIB_LIMIT)? {
                Some(v5) => Some(v5),
                None => open.read(8, image::DIB_LIMIT)?,
            }
        } else {
            None
        };
        (text, html, png, dib)
    };
    let text = text
        .map(|b| {
            let units: Vec<_> = b
                .chunks_exact(2)
                .map(|s| u16::from_le_bytes([s[0], s[1]]))
                .take_while(|&v| v != 0)
                .collect();
            String::from_utf16(&units).map_err(|_| "invalid clipboard UTF-16")
        })
        .transpose()?;
    let html = html
        .as_deref()
        .map(fragment)
        .transpose()?
        .map(str::to_owned);
    let png = match (png, dib) {
        (Some(mut p), _) => {
            p.truncate(image::png_file_length(&p)?);
            image::validate_png(&p)?;
            Some(p)
        }
        (_, Some(d)) => Some(image::dib_to_png(&d)?),
        _ => None,
    };
    Ok(Clipboard { text, html, png })
}
struct Block(*mut c_void);
impl Block {
    fn new(bytes: &[u8]) -> Result<Self, &'static str> {
        let block = Self(unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes.len()) });
        let dst = unsafe { GlobalLock(block.0) };
        if dst.is_null() {
            return Err("clipboard allocation failed");
        }
        unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst.cast(), bytes.len());
            GlobalUnlock(block.0);
        }
        Ok(block)
    }
}
impl Drop for Block {
    fn drop(&mut self) {
        unsafe { GlobalFree(self.0) };
    }
}
pub fn write(item: &Clipboard) -> Result<(), &'static str> {
    item.encode()?;
    let mut blocks = Vec::with_capacity(4);
    if let Some(s) = &item.text {
        if s.contains('\0') {
            return Err("embedded NUL in clipboard text");
        }
        let data: Vec<u8> = s
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect();
        blocks.push((13, Block::new(&data)?));
    }
    if let Some(s) = &item.html {
        let header = |a, b, c, d| {
            format!(
                "Version:1.0\r\nStartHTML:{a:010}\r\nEndHTML:{b:010}\r\nStartFragment:{c:010}\r\nEndFragment:{d:010}\r\n"
            )
        };
        let before = "<html><body><!--StartFragment-->";
        let after = "<!--EndFragment--></body></html>";
        let a = header(0, 0, 0, 0).len();
        let c = a + before.len();
        let d = c + s.len();
        let b = d + after.len();
        let doc = format!("{}{before}{s}{after}\0", header(a, b, c, d));
        blocks.push((format(b"HTML Format\0")?, Block::new(doc.as_bytes())?));
    }
    if let Some(png) = &item.png {
        blocks.push((17, Block::new(&image::png_to_dib(png)?)?));
        blocks.push((format(b"PNG\0")?, Block::new(png)?));
    }
    let _open = Open::acquire()?;
    if unsafe { EmptyClipboard() } == 0 {
        return Err("clipboard replace failed");
    }
    for (id, block) in blocks {
        if unsafe { SetClipboardData(id, block.0) }.is_null() {
            return Err("clipboard format publication failed");
        }
        std::mem::forget(block);
    }
    Ok(())
}
