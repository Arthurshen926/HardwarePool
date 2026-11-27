use super::{Bus, TargetKind, request};
use capyio_input::HapticsEffect;
use std::{
    ffi::OsString,
    fs::{File, OpenOptions},
    io,
    num::NonZeroU32,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use windows_sys::{
    Win32::{
        Devices::DeviceAndDriverInstallation::{
            CM_GET_DEVICE_INTERFACE_LIST_PRESENT, CM_Get_Device_Interface_List_SizeW,
            CM_Get_Device_Interface_ListW, CR_SUCCESS,
        },
        Foundation::{ERROR_IO_PENDING, WAIT_TIMEOUT},
        Storage::FileSystem::{FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE},
        System::{
            IO::{
                CancelIoEx, DeviceIoControl, GetOverlappedResult, GetOverlappedResultEx, OVERLAPPED,
            },
            Threading::CreateEventW,
        },
    },
    core::GUID,
};

const BUS_GUID: GUID = GUID::from_u128(0x96e42b22_f5e9_42f8_b043_ed0f932f014f);

#[derive(Clone)]
pub struct WindowsBus(Arc<File>);

impl WindowsBus {
    pub fn open() -> io::Result<Self> {
        let mut count = 0;
        let flags = CM_GET_DEVICE_INTERFACE_LIST_PRESENT;
        // Query only interfaces for the pinned ViGEm bus class.
        let status = unsafe {
            CM_Get_Device_Interface_List_SizeW(&mut count, &BUS_GUID, ptr::null(), flags)
        };
        if status != CR_SUCCESS || !(2..=32768).contains(&count) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("ViGEmBus interface unavailable ({status})"),
            ));
        }
        let mut paths = vec![0u16; count as usize];
        let status = unsafe {
            CM_Get_Device_Interface_ListW(&BUS_GUID, ptr::null(), paths.as_mut_ptr(), count, flags)
        };
        if status != CR_SUCCESS {
            return Err(io::Error::other(format!(
                "ViGEmBus enumeration failed ({status})"
            )));
        }
        let mut names = paths.split(|c| *c == 0).filter(|part| !part.is_empty());
        let name = names
            .next()
            .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
        if names.next().is_some() {
            return Err(io::Error::other("multiple ViGEmBus devices"));
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OVERLAPPED)
            .open(OsString::from_wide(name))?;
        Ok(Self(Arc::new(file)))
    }

    /// Each pending request owns a distinct event. Cancel and reap it before the
    /// borrowed buffers or stack OVERLAPPED can leave scope.
    fn transact(
        &self,
        code: u32,
        input: &[u8],
        output: &mut [u8],
        cancel: impl Fn() -> bool,
    ) -> io::Result<usize> {
        let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        let event = unsafe { OwnedHandle::from_raw_handle(raw) };
        let mut op = OVERLAPPED {
            hEvent: event.as_raw_handle(),
            ..Default::default()
        };
        let mut n = 0;
        let handle = self.0.as_raw_handle();
        let ok = unsafe {
            DeviceIoControl(
                handle,
                code,
                input.as_ptr().cast(),
                input.len() as u32,
                if output.is_empty() {
                    ptr::null_mut()
                } else {
                    output.as_mut_ptr().cast()
                },
                output.len() as u32,
                &mut n,
                &mut op,
            )
        };
        if ok != 0 {
            return Ok(n as usize);
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(ERROR_IO_PENDING as i32) {
            return Err(error);
        }
        loop {
            if unsafe { GetOverlappedResultEx(handle, &op, &mut n, 25, 0) } != 0 {
                return Ok(n as usize);
            }
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(WAIT_TIMEOUT as i32) {
                return Err(error);
            }
            if cancel() {
                unsafe {
                    CancelIoEx(handle, &op);
                    GetOverlappedResult(handle, &op, &mut n, 1);
                }
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "ViGEm request cancelled",
                ));
            }
        }
    }

    pub fn next_feedback(
        &self,
        kind: TargetKind,
        serial: NonZeroU32,
        stop: &AtomicBool,
    ) -> io::Result<HapticsEffect> {
        let (code, size) = kind.notification();
        let mut input = request::<16>(serial.get());
        input[..4].copy_from_slice(&(size as u32).to_le_bytes());
        let mut output = [0; 16];
        let n = self.transact(code, &input[..size], &mut output[..size], || {
            stop.load(Ordering::Acquire)
        })?;
        kind.feedback(
            serial,
            output
                .get(..n)
                .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?,
        )
    }
}
impl Bus for WindowsBus {
    fn write(&mut self, code: u32, request: &[u8]) -> io::Result<()> {
        let deadline = Instant::now() + Duration::from_secs(2);
        match self.transact(code, request, &mut [], || Instant::now() >= deadline) {
            // DS4 reports are instantaneous samples. An empty HID read queue
            // consumes no sample; keep the target attached for the next poll.
            Err(e)
                if code == super::DS4_SUBMIT
                    && e.raw_os_error()
                        == Some(windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS as i32) =>
            {
                Ok(())
            }
            result => result.map(|_| ()),
        }
    }
}
