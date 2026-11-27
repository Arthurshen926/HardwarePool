use std::sync::atomic::{AtomicBool, Ordering};
use std::{
    mem::size_of,
    ptr,
    time::{Duration, Instant},
};
use windows_sys::Win32::Media::Audio::*;
static BUFFER_FAULT: AtomicBool = AtomicBool::new(false);

fn ok(code: u32, operation: &str) -> Result<(), String> {
    if code == 0 {
        Ok(())
    } else {
        Err(format!(
            "Windows 音频自检{operation}失败（{code}），请检查设备是否可用或被独占"
        ))
    }
}
fn endpoint(input: bool) -> Result<u32, String> {
    let mut found = None;
    unsafe {
        let count = if input {
            waveInGetNumDevs()
        } else {
            waveOutGetNumDevs()
        };
        for id in 0..count {
            let name = if input {
                let mut caps = WAVEINCAPSW::default();
                if waveInGetDevCapsW(id as usize, &mut caps, size_of::<WAVEINCAPSW>() as u32) != 0 {
                    continue;
                }
                let name = caps.szPname;
                String::from_utf16_lossy(&name)
            } else {
                let mut caps = WAVEOUTCAPSW::default();
                if waveOutGetDevCapsW(id as usize, &mut caps, size_of::<WAVEOUTCAPSW>() as u32) != 0
                {
                    continue;
                }
                let name = caps.szPname;
                String::from_utf16_lossy(&name)
            };
            if name.contains("CapyIO") {
                if found.is_some() {
                    return Err("发现多个 CapyIO 音频端点，无法安全选择自检设备，请检查组件".into());
                }
                found = Some(id);
            }
        }
    }
    found.ok_or_else(|| {
        "未找到 CapyIO 虚拟音频端点，请打开设备就绪检查；远程桌面会话可能只提供远程音频".into()
    })
}

pub(super) fn run(input: bool, valid: &dyn Fn() -> bool) -> Result<(bool, bool), String> {
    if BUFFER_FAULT.load(Ordering::Acquire) {
        return Err("此前自检缓冲释放失败，请退出并重新打开节点后检查组件".into());
    }
    if !valid() {
        return Err("自检已取消".into());
    }
    let device = endpoint(input)?;
    let channels = if input { 1 } else { 2 };
    let seconds = if input { 5 } else { 3 };
    let mut pcm = vec![0i16; 48000 * seconds * channels];
    if !input {
        for (i, frame) in pcm.chunks_exact_mut(channels).enumerate() {
            // Three quiet 300 ms pulses, with 10 ms fades to avoid clicks.
            let phase = i % 48000;
            let gain = if phase < 14400 {
                (phase as f64 / 480.0)
                    .min((14400 - phase) as f64 / 480.0)
                    .min(1.0)
            } else {
                0.0
            };
            let sample =
                (600.0 * gain * (i as f64 * std::f64::consts::TAU * 440.0 / 48000.0).sin()) as i16;
            frame.fill(sample);
        }
    }
    let format = WAVEFORMATEX {
        wFormatTag: 1,
        nChannels: channels as u16,
        nSamplesPerSec: 48000,
        nAvgBytesPerSec: (48000 * channels * 2) as u32,
        nBlockAlign: (channels * 2) as u16,
        wBitsPerSample: 16,
        cbSize: 0,
    };
    let mut header = Box::new(WAVEHDR {
        lpData: pcm.as_mut_ptr().cast(),
        dwBufferLength: (pcm.len() * 2) as u32,
        ..Default::default()
    });
    let size = size_of::<WAVEHDR>() as u32;
    unsafe {
        let mut handle = ptr::null_mut();
        ok(
            if input {
                waveInOpen(&mut handle, device, &format, 0, 0, 0)
            } else {
                waveOutOpen(&mut handle, device, &format, 0, 0, 0)
            },
            "打开设备",
        )?;
        let prepared = if input {
            waveInPrepareHeader(handle, &mut *header, size)
        } else {
            waveOutPrepareHeader(handle, &mut *header, size)
        };
        if prepared != 0 {
            if input {
                waveInClose(handle);
            } else {
                waveOutClose(handle);
            }
            return ok(prepared, "准备缓冲").map(|_| (false, false));
        }
        let launch = if input {
            let added = waveInAddBuffer(handle, &mut *header, size);
            if added == 0 {
                waveInStart(handle)
            } else {
                added
            }
        } else {
            waveOutWrite(handle, &mut *header, size)
        };
        let deadline = Instant::now() + Duration::from_millis((seconds * 1000 + 500) as u64);
        while launch == 0 && Instant::now() < deadline && valid() {
            // WinMM owns the prepared header until completion/reset. Volatile
            // reads observe its completion flag without a callback or PCM copy.
            let flags = ptr::read_volatile(ptr::addr_of!(header.dwFlags));
            if flags & WHDR_DONE != 0 {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let completed = ptr::read_volatile(ptr::addr_of!(header.dwFlags)) & WHDR_DONE != 0;
        if input {
            waveInReset(handle);
        } else {
            waveOutReset(handle);
        }
        let recorded = header.dwBytesRecorded as usize;
        let unprepared = if input {
            waveInUnprepareHeader(handle, &mut *header, size)
        } else {
            waveOutUnprepareHeader(handle, &mut *header, size)
        };
        let closed = if input {
            waveInClose(handle)
        } else {
            waveOutClose(handle)
        };
        // Never free a buffer still owned by a failed native device. This rare
        // error leaks only this fixed bounded allocation, rather than causing UAF.
        if unprepared != 0 {
            BUFFER_FAULT.store(true, Ordering::Release);
            std::mem::forget(header);
            std::mem::forget(pcm);
            return Err("Windows 自检缓冲未能释放，请停止音频并检查组件".into());
        }
        ok(launch, "启动")?;
        ok(closed, "关闭设备")?;
        if !valid() {
            return Err("自检已取消".into());
        }
        if input {
            let samples = (recorded / 2).min(pcm.len());
            Ok((
                samples > 0,
                pcm[..samples].iter().any(|s| s.unsigned_abs() > 32),
            ))
        } else if completed {
            Ok((false, false))
        } else {
            Err("测试音播放未在限时内完成，请检查 Windows 音频端点".into())
        }
    }
}
