//! Android NDK MediaCodec binding. One codec belongs to one native audio worker.
use capyio_audio::codec::OpusBlockCodec;
use std::{
    ffi::{c_char, c_void},
    ptr::NonNull,
};

#[repr(C)]
#[derive(Default)]
struct Info {
    offset: i32,
    size: i32,
    time: i64,
    flags: u32,
}
#[link(name = "mediandk")]
unsafe extern "C" {
    fn AMediaCodec_createEncoderByType(mime: *const c_char) -> *mut c_void;
    fn AMediaCodec_createDecoderByType(mime: *const c_char) -> *mut c_void;
    fn AMediaCodec_configure(
        codec: *mut c_void,
        format: *const c_void,
        window: *mut c_void,
        crypto: *mut c_void,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_start(codec: *mut c_void) -> i32;
    fn AMediaCodec_stop(codec: *mut c_void) -> i32;
    fn AMediaCodec_delete(codec: *mut c_void) -> i32;
    fn AMediaFormat_new() -> *mut c_void;
    fn AMediaFormat_delete(f: *mut c_void) -> i32;
    fn AMediaFormat_setInt32(f: *mut c_void, key: *const c_char, value: i32);
    fn AMediaFormat_setString(f: *mut c_void, key: *const c_char, value: *const c_char);
    fn AMediaFormat_setBuffer(f: *mut c_void, key: *const c_char, data: *const c_void, len: usize);
    fn AMediaCodec_dequeueInputBuffer(codec: *mut c_void, timeout_us: i64) -> isize;
    fn AMediaCodec_getInputBuffer(codec: *mut c_void, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_queueInputBuffer(
        codec: *mut c_void,
        index: usize,
        offset: isize,
        size: usize,
        time: u64,
        flags: u32,
    ) -> i32;
    fn AMediaCodec_dequeueOutputBuffer(
        codec: *mut c_void,
        info: *mut Info,
        timeout_us: i64,
    ) -> isize;
    fn AMediaCodec_getOutputBuffer(codec: *mut c_void, index: usize, size: *mut usize) -> *mut u8;
    fn AMediaCodec_releaseOutputBuffer(codec: *mut c_void, index: usize, render: bool) -> i32;
}
pub(super) struct AndroidOpus(NonNull<c_void>);
impl AndroidOpus {
    pub fn open(encode: bool, channels: u8, hifi: bool) -> Option<Self> {
        if !(1..=2).contains(&channels) {
            return None;
        }
        // Android copies all format values in configure. No buffer crosses its owner's lifetime.
        unsafe {
            let mime = c"audio/opus".as_ptr();
            let raw = if encode {
                AMediaCodec_createEncoderByType(mime)
            } else {
                AMediaCodec_createDecoderByType(mime)
            };
            let codec = Self(NonNull::new(raw)?);
            let fmt = NonNull::new(AMediaFormat_new())?.as_ptr();
            AMediaFormat_setString(fmt, c"mime".as_ptr(), mime);
            AMediaFormat_setInt32(fmt, c"sample-rate".as_ptr(), 48000);
            AMediaFormat_setInt32(fmt, c"channel-count".as_ptr(), channels.into());
            AMediaFormat_setInt32(fmt, c"pcm-encoding".as_ptr(), 2);
            AMediaFormat_setInt32(fmt, c"priority".as_ptr(), 0);
            if encode {
                // MediaCodec uses bits per second. Opus uses its platform audio defaults.
                AMediaFormat_setInt32(
                    fmt,
                    c"bitrate".as_ptr(),
                    if !hifi {
                        64_000
                    } else if channels == 2 {
                        256_000
                    } else {
                        128_000
                    },
                );
            } else {
                let mut head = *b"OpusHead\x01\x00\x00\x00\x80\xbb\x00\x00\x00\x00\x00";
                head[9] = channels;
                AMediaFormat_setBuffer(fmt, c"csd-0".as_ptr(), head.as_ptr().cast(), head.len());
                let zero = 0u64;
                for key in [c"csd-1", c"csd-2"] {
                    AMediaFormat_setBuffer(fmt, key.as_ptr(), (&zero as *const u64).cast(), 8);
                }
            }
            let status = AMediaCodec_configure(
                raw,
                fmt,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                u32::from(encode),
            );
            AMediaFormat_delete(fmt);
            if status != 0 || AMediaCodec_start(raw) != 0 {
                None
            } else {
                Some(codec)
            }
        }
    }
}
impl Drop for AndroidOpus {
    fn drop(&mut self) {
        unsafe {
            AMediaCodec_stop(self.0.as_ptr());
            AMediaCodec_delete(self.0.as_ptr());
        }
    }
}
impl OpusBlockCodec for AndroidOpus {
    fn transform(&mut self, input: &[u8], out: &mut [u8], pts: u64) -> Option<usize> {
        unsafe {
            let raw = self.0.as_ptr();
            let slot = usize::try_from(AMediaCodec_dequeueInputBuffer(raw, 5000)).ok()?;
            let mut cap = 0;
            let dest = NonNull::new(AMediaCodec_getInputBuffer(raw, slot, &mut cap))?;
            if input.len() > cap {
                return None;
            }
            std::ptr::copy_nonoverlapping(input.as_ptr(), dest.as_ptr(), input.len());
            if AMediaCodec_queueInputBuffer(raw, slot, 0, input.len(), pts, 0) != 0 {
                return None;
            }
            for _ in 0..5 {
                let mut info = Info::default();
                let index = AMediaCodec_dequeueOutputBuffer(raw, &mut info, 5000);
                if index == -2 || index == -3 {
                    continue;
                }
                let slot = usize::try_from(index).ok()?;
                let mut capacity = 0;
                let data = AMediaCodec_getOutputBuffer(raw, slot, &mut capacity);
                let offset = usize::try_from(info.offset).unwrap_or(usize::MAX);
                let size = usize::try_from(info.size).unwrap_or(usize::MAX);
                let config = info.flags & 2 != 0;
                let valid = !data.is_null()
                    && size > 0
                    && size <= out.len()
                    && offset.checked_add(size).is_some_and(|end| end <= capacity);
                if !config && valid {
                    std::ptr::copy_nonoverlapping(data.add(offset), out.as_mut_ptr(), size);
                }
                AMediaCodec_releaseOutputBuffer(raw, slot, false);
                if !config {
                    return valid.then_some(size);
                }
            }
            None
        }
    }
}
