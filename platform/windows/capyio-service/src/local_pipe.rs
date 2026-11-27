use std::{
    ffi::c_void,
    fs::OpenOptions,
    mem,
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr,
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::{Duration, Instant},
};

use serde::{Serialize, de::DeserializeOwned};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, ERROR_ACCESS_DENIED, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_NO_DATA,
        ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, ERROR_PIPE_LISTENING, GetLastError, HANDLE,
        INVALID_HANDLE_VALUE, LocalFree,
    },
    Security::{
        Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1},
        PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX, ReadFile,
        SECURITY_IDENTIFICATION, WriteFile,
    },
    System::{
        Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_NOWAIT,
            PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
        },
        Threading::{
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, SetWaitableTimer,
            TIMER_ALL_ACCESS, WaitForSingleObject,
        },
    },
};

pub(crate) const MAX_CONTROL_BYTES: usize = 4 * 1024;
const IO_DEADLINE: Duration = Duration::from_secs(2);
const CLIENT_RESPONSE_DEADLINE: Duration = Duration::from_secs(10);
const RETRY_INTERVAL: Duration = Duration::from_millis(10);

pub(crate) struct HighResTimer(OwnedHandle);

impl HighResTimer {
    pub(crate) fn new() -> Option<Self> {
        // SAFETY: creates an unnamed high-resolution waitable timer owned by Self.
        let handle = unsafe {
            CreateWaitableTimerExW(
                ptr::null(),
                ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                TIMER_ALL_ACCESS,
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            // SAFETY: handle is freshly created and uniquely owned here.
            Some(Self(unsafe { OwnedHandle::from_raw_handle(handle.cast()) }))
        }
    }

    pub(crate) fn sleep_micros(&self, micros: u32) {
        let due_time = -(i64::from(micros.max(1)) * 10);
        let handle = self.0.as_raw_handle() as HANDLE;
        // SAFETY: self.0 owns a valid waitable timer handle and due_time outlives SetWaitableTimer.
        if unsafe { SetWaitableTimer(handle, &due_time, 0, None, ptr::null(), 0) } != 0 {
            let timeout_ms = (micros / 1000).saturating_add(2);
            unsafe {
                WaitForSingleObject(handle, timeout_ms);
            }
        } else {
            thread::sleep(Duration::from_millis(1));
        }
    }
}

fn wait_pipe_retry(attempt: &mut u32, realtime: bool, timer: Option<&HighResTimer>) {
    if !realtime {
        thread::sleep(RETRY_INTERVAL);
        return;
    }
    let count = *attempt;
    *attempt = count.saturating_add(1);
    if count < 64 {
        std::hint::spin_loop();
    } else if count < 192 {
        thread::yield_now();
    } else if let Some(timer) = timer {
        timer.sleep_micros(400);
    } else {
        thread::sleep(Duration::from_millis(1));
    }
}

pub(crate) fn invoke<Request: Serialize, Response: DeserializeOwned>(
    pipe_name: &str,
    request: &Request,
) -> Result<Response, String> {
    invoke_with_open_timeout(pipe_name, request, IO_DEADLINE)
}

pub(crate) fn try_invoke<Request: Serialize, Response: DeserializeOwned>(
    pipe_name: &str,
    request: &Request,
) -> Result<Response, String> {
    invoke_with_open_timeout(pipe_name, request, Duration::from_millis(100))
}

fn invoke_with_open_timeout<Request: Serialize, Response: DeserializeOwned>(
    pipe_name: &str,
    request: &Request,
    open_timeout: Duration,
) -> Result<Response, String> {
    let payload = serde_json::to_vec(request).map_err(|_| "encode local control request")?;
    let mut pipe = open_client_pipe(pipe_name, open_timeout)?;
    write_frame(&pipe, &payload, MAX_CONTROL_BYTES)?;
    let response_payload = read_frame(&mut pipe, MAX_CONTROL_BYTES, CLIENT_RESPONSE_DEADLINE)?;
    serde_json::from_slice(&response_payload)
        .map_err(|_| "invalid local control response".to_owned())
}

pub(crate) fn wake(pipe_name: &str) {
    let _ = open_client_pipe(pipe_name, Duration::ZERO);
}

pub(crate) fn open_client_pipe(
    pipe_name: &str,
    open_timeout: Duration,
) -> Result<std::fs::File, String> {
    let deadline = Instant::now() + open_timeout;
    let mut options = OpenOptions::new();
    // Pipe access checks need identification only, including SCM shutdown wakeups.
    options
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION);
    loop {
        match options.open(pipe_name) {
            Ok(pipe) => return Ok(pipe),
            Err(error) if Instant::now() < deadline => {
                let code = error.raw_os_error().unwrap_or_default() as u32;
                if matches!(
                    code,
                    ERROR_PIPE_BUSY | ERROR_ACCESS_DENIED | ERROR_FILE_NOT_FOUND
                ) {
                    thread::sleep(RETRY_INTERVAL);
                    continue;
                }
                return Err("local control host is unavailable".to_owned());
            }
            Err(_) => return Err("local control host is unavailable".to_owned()),
        }
    }
}

fn write_handle_all(
    handle: HANDLE,
    buffer: &[u8],
    timeout: Duration,
    realtime: bool,
    timer: Option<&HighResTimer>,
    err_msg: &'static str,
    timeout_msg: &'static str,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut offset = 0;
    let mut attempt = 0_u32;
    while offset < buffer.len() && Instant::now() < deadline {
        let mut written = 0_u32;
        // SAFETY: the caller holds a connected pipe handle and buffer is valid for
        // this bounded write. Handles may use PIPE_NOWAIT.
        let result = unsafe {
            WriteFile(
                handle,
                buffer[offset..].as_ptr(),
                u32::try_from(buffer.len() - offset).expect("control buffer fits u32"),
                &mut written,
                ptr::null_mut(),
            )
        };
        if result != 0 && written > 0 {
            offset += written as usize;
            attempt = 0;
            continue;
        }
        // SAFETY: GetLastError immediately follows WriteFile.
        let error = unsafe { GetLastError() };
        if result != 0 || error == ERROR_NO_DATA {
            wait_pipe_retry(&mut attempt, realtime, timer);
            continue;
        }
        return Err(err_msg.to_owned());
    }
    (offset == buffer.len())
        .then_some(())
        .ok_or_else(|| timeout_msg.to_owned())
}

fn read_handle_exact(
    handle: HANDLE,
    buffer: &mut [u8],
    timeout: Duration,
    realtime: bool,
    timer: Option<&HighResTimer>,
    err_msg: &'static str,
    timeout_msg: &'static str,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut offset = 0;
    let mut attempt = 0_u32;
    while offset < buffer.len() && Instant::now() < deadline {
        let mut read = 0_u32;
        // SAFETY: the caller holds a connected pipe handle and buffer is valid for
        // this bounded read. Handles may use PIPE_NOWAIT.
        let result = unsafe {
            ReadFile(
                handle,
                buffer[offset..].as_mut_ptr(),
                u32::try_from(buffer.len() - offset).expect("control buffer fits u32"),
                &mut read,
                ptr::null_mut(),
            )
        };
        if result != 0 && read > 0 {
            offset += read as usize;
            attempt = 0;
            continue;
        }
        // SAFETY: GetLastError immediately follows ReadFile.
        let error = unsafe { GetLastError() };
        if result == 0 && error == ERROR_BROKEN_PIPE {
            break;
        }
        if result != 0 || error == ERROR_NO_DATA {
            wait_pipe_retry(&mut attempt, realtime, timer);
            continue;
        }
        return Err(err_msg.to_owned());
    }
    (offset == buffer.len())
        .then_some(())
        .ok_or_else(|| timeout_msg.to_owned())
}

pub(crate) fn write_client_all(
    stream: &std::fs::File,
    buffer: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    write_handle_all(
        stream.as_raw_handle() as HANDLE,
        buffer,
        timeout,
        false,
        None,
        "write local control pipe",
        "local control write timed out",
    )
}

pub(crate) fn write_realtime_all(
    stream: &std::fs::File,
    buffer: &[u8],
    timeout: Duration,
    timer: Option<&HighResTimer>,
) -> Result<(), String> {
    write_handle_all(
        stream.as_raw_handle() as HANDLE,
        buffer,
        timeout,
        true,
        timer,
        "write local control pipe",
        "local control write timed out",
    )
}

pub(crate) fn write_frame(
    stream: &std::fs::File,
    payload: &[u8],
    max_bytes: usize,
) -> Result<(), String> {
    if payload.is_empty() || payload.len() > max_bytes {
        return Err("local control message is outside bounds".to_owned());
    }
    let length = u32::try_from(payload.len()).map_err(|_| "control message length overflow")?;
    write_client_all(stream, &length.to_le_bytes(), IO_DEADLINE)?;
    write_client_all(stream, payload, IO_DEADLINE)
}

pub(crate) fn read_frame(
    stream: &mut std::fs::File,
    max_bytes: usize,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    let mut length = [0_u8; 4];
    read_client_exact(stream, &mut length, timeout)?;
    let length = usize::try_from(u32::from_le_bytes(length))
        .map_err(|_| "local control response length overflow".to_owned())?;
    if length == 0 || length > max_bytes {
        return Err("local control response is outside bounds".to_owned());
    }
    let mut payload = vec![0_u8; length];
    read_client_exact(stream, &mut payload, timeout)?;
    Ok(payload)
}

pub(crate) fn read_client_exact(
    stream: &std::fs::File,
    buffer: &mut [u8],
    timeout: Duration,
) -> Result<(), String> {
    read_handle_exact(
        stream.as_raw_handle() as HANDLE,
        buffer,
        timeout,
        false,
        None,
        "read local control response",
        "local control response timed out",
    )
}

pub(crate) fn read_realtime_exact(
    stream: &std::fs::File,
    buffer: &mut [u8],
    timeout: Duration,
    timer: Option<&HighResTimer>,
) -> Result<(), String> {
    read_handle_exact(
        stream.as_raw_handle() as HANDLE,
        buffer,
        timeout,
        true,
        timer,
        "read local control response",
        "local control response timed out",
    )
}

pub struct NamedPipe {
    handle: HANDLE,
    max_bytes: usize,
}

fn audio_pipe_name(stream: capyio_core::StreamId) -> String {
    format!(r"\\.\pipe\CapyIO.Audio.Media.{stream}")
}

pub(crate) fn open_delegated(name: &str) -> Result<std::fs::File, String> {
    let deadline = Instant::now() + IO_DEADLINE;
    loop {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .access_mode(0x100183)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name);
        match file {
            Ok(file) => {
                verify_broker_server(&file)?;
                set_nonblocking(&file)?;
                return Ok(file);
            }
            Err(e)
                if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32)
                    && Instant::now() < deadline =>
            {
                thread::sleep(RETRY_INTERVAL)
            }
            Err(e) => return Err(format!("open configured CapyIOBroker endpoint: {e}")),
        }
    }
}

impl NamedPipe {
    pub(crate) fn try_connect(&self) -> Result<bool, String> {
        if unsafe { ConnectNamedPipe(self.handle, ptr::null_mut()) } != 0 {
            return Ok(true);
        }
        match unsafe { GetLastError() } {
            ERROR_PIPE_CONNECTED => Ok(true),
            ERROR_PIPE_LISTENING => Ok(false),
            ERROR_NO_DATA => {
                self.disconnect();
                Ok(false)
            }
            _ => Err("connect broker endpoint".into()),
        }
    }
    pub(crate) fn writer(&self, principal: &crate::BrokerPrincipal) -> Result<(u32, i64), String> {
        principal.verify_writer(self.handle)
    }
    pub(crate) fn peek_frame(&self, event: Option<(u32, usize)>) -> Result<Option<u32>, String> {
        let mut available = 0;
        let mut prefix = [0u8; 4];
        let mut read = 0;
        if unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                self.handle,
                prefix.as_mut_ptr().cast(),
                4,
                &mut read,
                &mut available,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err("broker connection closed".into());
        }
        if read != 4 {
            return Ok(None);
        }
        let prefix = u32::from_le_bytes(prefix);
        let required = match event {
            Some((marker, size)) if prefix == marker => size,
            _ if prefix > 0 && prefix as usize <= self.max_bytes => prefix as usize + 4,
            _ => return Err("invalid broker frame length".into()),
        };
        Ok((available as usize >= required).then_some(prefix))
    }
    pub(crate) fn create_exclusive(pipe_name: &str, pipe_sddl: &str) -> Result<Self, String> {
        Self::create_with_flags(
            pipe_name,
            pipe_sddl,
            FILE_FLAG_FIRST_PIPE_INSTANCE,
            MAX_CONTROL_BYTES,
            1,
        )
    }

    /// User-host control only; existing service endpoints retain their 4 KiB limit.
    pub fn create_node_api(pipe_name: &str, pipe_sddl: &str, first: bool) -> Result<Self, String> {
        Self::create_with_flags(
            pipe_name,
            pipe_sddl,
            if first {
                FILE_FLAG_FIRST_PIPE_INSTANCE
            } else {
                0
            },
            NODE_API_BYTES,
            4,
        )
    }

    fn create_with_flags(
        pipe_name: &str,
        pipe_sddl: &str,
        flags: u32,
        max_bytes: usize,
        instances: u32,
    ) -> Result<Self, String> {
        let mut descriptor = SecurityDescriptor::new(pipe_sddl)?;
        let attributes = SECURITY_ATTRIBUTES {
            nLength: u32::try_from(mem::size_of::<SECURITY_ATTRIBUTES>())
                .expect("SECURITY_ATTRIBUTES size fits u32"),
            lpSecurityDescriptor: descriptor.as_mut_ptr(),
            bInheritHandle: 0,
        };
        let name = wide(pipe_name);
        let deadline = Instant::now() + IO_DEADLINE;
        loop {
            // SAFETY: the name and security descriptor remain alive for this
            // call. A successful handle is exclusively owned by Self.
            let handle = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_DUPLEX | flags,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    instances,
                    max_bytes as u32 + 4,
                    max_bytes as u32 + 4,
                    0,
                    &attributes,
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                return Ok(Self { handle, max_bytes });
            }
            // SAFETY: GetLastError immediately follows CreateNamedPipeW.
            if unsafe { GetLastError() } == ERROR_PIPE_BUSY && Instant::now() < deadline {
                thread::sleep(RETRY_INTERVAL);
                continue;
            }
            return Err("create local control pipe".to_owned());
        }
    }

    fn client_pid(&self) -> Result<u32, String> {
        let mut pid = 0;
        if unsafe {
            windows_sys::Win32::System::Pipes::GetNamedPipeClientProcessId(self.handle, &mut pid)
        } == 0
            || pid == 0
        {
            return Err("identify media pipe client".into());
        }
        Ok(pid)
    }
    pub(crate) fn open_audio_worker_pipe(
        &self,
        stream: capyio_core::StreamId,
    ) -> Result<std::fs::File, String> {
        let caller = self.client_pid()?;
        let file = open_client_pipe(&audio_pipe_name(stream), Duration::from_secs(2))?;
        let mut pid = 0;
        if unsafe {
            windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId(
                file.as_raw_handle() as HANDLE,
                &mut pid,
            )
        } == 0
            || pid != caller
        {
            return Err("audio media pipe does not belong to lifecycle caller".into());
        }
        Ok(file)
    }
    pub fn create_audio(stream: capyio_core::StreamId) -> Result<Self, String> {
        Self::create_exclusive(
            &audio_pipe_name(stream),
            &format!(
                "D:P(A;;GA;;;SY)(A;;GA;;;{})",
                crate::current_process_user_sid()?
            ),
        )
    }
    pub fn wait_for_audio_broker(&self, stop: &AtomicBool) -> Result<bool, String> {
        while self.wait_for_client(stop)? {
            if self.client_pid().and_then(verify_broker_pid).is_ok() {
                return Ok(true);
            }
            self.disconnect();
        }
        Ok(false)
    }
    pub fn receive_audio(&self) -> Result<Option<Vec<u8>>, String> {
        let mut available = 0;
        if unsafe {
            windows_sys::Win32::System::Pipes::PeekNamedPipe(
                self.handle,
                ptr::null_mut(),
                0,
                ptr::null_mut(),
                &mut available,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err("audio media pipe closed".into());
        }
        if available < 2 {
            return Ok(None);
        }
        let mut prefix = [0; 2];
        self.read_exact(&mut prefix)?;
        let size = usize::from(u16::from_be_bytes(prefix));
        if !(104..=1200).contains(&size) {
            return Err("invalid local audio fragment".into());
        }
        let mut out = vec![0; size];
        self.read_exact(&mut out)?;
        Ok(Some(out))
    }
    pub fn send_audio(&self, fragment: &[u8]) -> Result<(), String> {
        if !(104..=1200).contains(&fragment.len()) {
            return Err("invalid local audio fragment".into());
        }
        let mut frame = (fragment.len() as u16).to_be_bytes().to_vec();
        frame.extend_from_slice(fragment);
        self.write_all(&frame)
    }
    pub fn wait_for_client(&self, stop: &AtomicBool) -> Result<bool, String> {
        while !stop.load(Ordering::Acquire) {
            // SAFETY: handle is a live named-pipe handle and no OVERLAPPED
            // structure is used in non-blocking mode.
            if unsafe { ConnectNamedPipe(self.handle, ptr::null_mut()) } != 0 {
                return Ok(true);
            }
            // SAFETY: GetLastError immediately follows ConnectNamedPipe.
            match unsafe { GetLastError() } {
                ERROR_PIPE_CONNECTED => return Ok(true),
                ERROR_PIPE_LISTENING => thread::sleep(RETRY_INTERVAL),
                ERROR_NO_DATA => {
                    self.disconnect();
                    thread::sleep(RETRY_INTERVAL);
                }
                _ => return Err("connect local control pipe".to_owned()),
            }
        }
        Ok(false)
    }

    pub fn disconnect(&self) {
        // SAFETY: handle is a live pipe instance. A raced disconnect is benign.
        unsafe {
            DisconnectNamedPipe(self.handle);
        }
    }

    pub fn read_json<T: DeserializeOwned>(&self) -> Result<T, String> {
        let mut length = [0_u8; 4];
        self.read_exact(&mut length)?;
        let length = usize::try_from(u32::from_le_bytes(length))
            .map_err(|_| "local control request length overflow".to_owned())?;
        if length == 0 || length > self.max_bytes {
            return Err("local control request outside bounds".to_owned());
        }
        let mut payload = vec![0_u8; length];
        self.read_exact(&mut payload)?;
        serde_json::from_slice(&payload).map_err(|_| "invalid local control request".to_owned())
    }

    pub(crate) fn write_json<T: Serialize>(&self, response: &T) -> Result<(), String> {
        self.write_response(response)?;
        // Existing service transport retains its delivery semantics.
        if unsafe { FlushFileBuffers(self.handle) } == 0 {
            return Err("flush local control response".to_owned());
        }
        Ok(())
    }

    pub fn write_node_response<T: Serialize>(&self, response: &T) -> Result<(), String> {
        self.write_acknowledged_response(response)
    }

    /// The instance's own framing limit applies to both Node and service responses.
    pub(crate) fn write_acknowledged_response<T: Serialize>(
        &self,
        response: &T,
    ) -> Result<(), String> {
        self.write_response(response)?;
        let mut ack = [0u8];
        self.read_exact(&mut ack)?;
        if ack != [1] {
            return Err("invalid pipe response acknowledgement".into());
        }
        Ok(())
    }

    pub(crate) fn write_response<T: Serialize>(&self, response: &T) -> Result<(), String> {
        let payload = serde_json::to_vec(response).map_err(|_| "encode local control response")?;
        if payload.is_empty() || payload.len() > self.max_bytes {
            return Err("local control response outside bounds".to_owned());
        }
        let length = u32::try_from(payload.len()).map_err(|_| "control response overflow")?;
        self.write_all(&length.to_le_bytes())?;
        self.write_all(&payload)?;
        Ok(())
    }

    pub(crate) fn read_exact(&self, buffer: &mut [u8]) -> Result<(), String> {
        read_handle_exact(
            self.handle,
            buffer,
            IO_DEADLINE,
            false,
            None,
            "read local control pipe",
            "local control read timed out",
        )
    }

    pub(crate) fn read_realtime_exact(
        &self,
        buffer: &mut [u8],
        timer: Option<&HighResTimer>,
    ) -> Result<(), String> {
        read_handle_exact(
            self.handle,
            buffer,
            IO_DEADLINE,
            true,
            timer,
            "read local control pipe",
            "local control read timed out",
        )
    }

    pub(crate) fn write_all(&self, buffer: &[u8]) -> Result<(), String> {
        write_handle_all(
            self.handle,
            buffer,
            IO_DEADLINE,
            false,
            None,
            "write local control pipe",
            "local control write timed out",
        )
    }

    pub(crate) fn write_realtime_all(
        &self,
        buffer: &[u8],
        timer: Option<&HighResTimer>,
    ) -> Result<(), String> {
        write_handle_all(
            self.handle,
            buffer,
            IO_DEADLINE,
            true,
            timer,
            "write local control pipe",
            "local control write timed out",
        )
    }
}

impl Drop for NamedPipe {
    fn drop(&mut self) {
        // SAFETY: this object exclusively owns the live pipe handle.
        unsafe {
            CloseHandle(self.handle);
        }
    }
}

struct SecurityDescriptor(PSECURITY_DESCRIPTOR);

impl SecurityDescriptor {
    fn new(pipe_sddl: &str) -> Result<Self, String> {
        let sddl = wide(pipe_sddl);
        let mut descriptor = ptr::null_mut();
        // SAFETY: SDDL is terminated immutable UTF-16 and LocalFree releases
        // the returned descriptor in Drop.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut descriptor,
                ptr::null_mut(),
            )
        } == 0
        {
            return Err("create local control pipe ACL".to_owned());
        }
        Ok(Self(descriptor))
    }

    fn as_mut_ptr(&mut self) -> *mut c_void {
        self.0.cast()
    }
}

impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        // SAFETY: ConvertStringSecurityDescriptor allocated this descriptor.
        unsafe {
            LocalFree(self.0.cast());
        }
    }
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

const NODE_API_BYTES: usize = 1024 * 1024;

/// Current-user node command transport. No media payloads use this endpoint.
pub fn invoke_node<Request: Serialize, Response: DeserializeOwned>(
    pipe_name: &str,
    request: &Request,
) -> Result<Response, String> {
    invoke_node_with_timeout(pipe_name, request, Duration::from_secs(60))
}

pub fn invoke_node_with_timeout<Request: Serialize, Response: DeserializeOwned>(
    pipe_name: &str,
    request: &Request,
    response_timeout: Duration,
) -> Result<Response, String> {
    let payload = serde_json::to_vec(request).map_err(|_| "encode node request")?;
    let mut pipe = open_client_pipe(pipe_name, IO_DEADLINE)?;
    verify_node_server(&pipe)?;
    let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
    if unsafe {
        windows_sys::Win32::System::Pipes::SetNamedPipeHandleState(
            pipe.as_raw_handle() as HANDLE,
            &mode,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        return Err("configure bounded node API I/O".into());
    }
    write_frame(&pipe, &payload, NODE_API_BYTES)?;
    let response = read_frame(&mut pipe, NODE_API_BYTES, response_timeout)?;
    write_client_all(&pipe, &[1], IO_DEADLINE)
        .map_err(|_| "acknowledge node response".to_owned())?;
    serde_json::from_slice(&response).map_err(|_| "invalid node response".into())
}

// The client only sends commands to this installed executable, under the pipe's
// current-user ACL. Do not send enrollment PINs to an arbitrary endpoint owner.
fn verify_node_server(pipe: &std::fs::File) -> Result<(), String> {
    use windows_sys::Win32::System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW},
    };
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } == 0 {
        return Err("identify node API host".into());
    }
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err("inspect node API host".into());
    }
    let mut image = vec![0u16; 32768];
    let mut length = image.len() as u32;
    let result = unsafe { QueryFullProcessImageNameW(process, 0, image.as_mut_ptr(), &mut length) };
    unsafe {
        CloseHandle(process);
    }
    if result == 0 {
        return Err("read node API host identity".into());
    }
    let actual = std::path::PathBuf::from(String::from_utf16_lossy(&image[..length as usize]));
    let expected = std::env::current_exe().map_err(|_| "locate node executable")?;
    let actual = actual.canonicalize().map_err(|_| "resolve node API host")?;
    let expected = expected
        .canonicalize()
        .map_err(|_| "resolve node executable")?;
    if !actual
        .to_string_lossy()
        .eq_ignore_ascii_case(&expected.to_string_lossy())
    {
        return Err("node API host executable mismatch; exit the old node before upgrading".into());
    }
    Ok(())
}

/// Keeps a service reservation alive until the client has opened the shared object.
pub(crate) fn invoke_service_handoff<T>(
    pipe_name: &str,
    request: &impl Serialize,
    acquire: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let mut pipe = open_client_pipe(pipe_name, IO_DEADLINE)?;
    verify_broker_server(&pipe)?;
    set_nonblocking(&pipe)?;
    let payload = serde_json::to_vec(request).map_err(|_| "encode camera allocation request")?;
    write_frame(&pipe, &payload, MAX_CONTROL_BYTES)?;
    let bytes = read_frame(&mut pipe, MAX_CONTROL_BYTES, IO_DEADLINE)?;
    let reply: Result<(), String> =
        serde_json::from_slice(&bytes).map_err(|_| "invalid camera allocation response")?;
    let result = reply.and_then(|()| acquire());
    write_client_all(&pipe, &[1], IO_DEADLINE)
        .map_err(|_| "acknowledge camera allocation".to_owned())?;
    result
}

fn verify_broker_server(pipe: &std::fs::File) -> Result<(), String> {
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle() as HANDLE, &mut pid) } == 0 {
        return Err("identify broker service".into());
    }
    verify_broker_pid(pid)
}

fn verify_broker_pid(pid: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatusEx, SC_MANAGER_CONNECT,
        SC_STATUS_PROCESS_INFO, SERVICE_QUERY_STATUS, SERVICE_STATUS_PROCESS,
    };
    let manager = unsafe { OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT) };
    if manager.is_null() {
        return Err("inspect service manager".into());
    }
    let name = wide(crate::SERVICE_NAME);
    let service = unsafe { OpenServiceW(manager, name.as_ptr(), SERVICE_QUERY_STATUS) };
    unsafe { CloseServiceHandle(manager) };
    if service.is_null() {
        return Err("CapyIO Broker is not installed".into());
    }
    let mut status: SERVICE_STATUS_PROCESS = unsafe { mem::zeroed() };
    let mut needed = 0;
    let queried = unsafe {
        QueryServiceStatusEx(
            service,
            SC_STATUS_PROCESS_INFO,
            (&raw mut status).cast(),
            mem::size_of_val(&status) as u32,
            &mut needed,
        )
    };
    unsafe { CloseServiceHandle(service) };
    if queried == 0 || pid == 0 || pid != status.dwProcessId {
        return Err("local endpoint does not belong to CapyIO Broker".into());
    }
    Ok(())
}

/// A bounded request to the SCM-identified broker. Ack releases the pipe instance.
pub(crate) fn invoke_broker<Request: Serialize, Response: DeserializeOwned>(
    pipe_name: &str,
    request: &Request,
) -> Result<Response, String> {
    let mut pipe = open_client_pipe(pipe_name, Duration::from_millis(100))?;
    verify_broker_server(&pipe)?;
    set_nonblocking(&pipe)?;
    let payload = serde_json::to_vec(request).map_err(|_| "encode broker request")?;
    write_frame(&pipe, &payload, MAX_CONTROL_BYTES)?;
    let response = read_frame(&mut pipe, MAX_CONTROL_BYTES, CLIENT_RESPONSE_DEADLINE)?;
    write_client_all(&pipe, &[1], IO_DEADLINE)
        .map_err(|_| "acknowledge broker response".to_owned())?;
    serde_json::from_slice(&response).map_err(|_| "invalid broker response".into())
}

fn set_nonblocking(pipe: &std::fs::File) -> Result<(), String> {
    use windows_sys::Win32::System::Pipes::SetNamedPipeHandleState;
    let mode = PIPE_READMODE_BYTE | PIPE_NOWAIT;
    if unsafe {
        SetNamedPipeHandleState(
            pipe.as_raw_handle() as HANDLE,
            &mode,
            ptr::null(),
            ptr::null(),
        )
    } == 0
    {
        return Err("configure broker response deadline".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicUsize, mpsc};

    #[test]
    fn realtime_pipe_completes_125hz_round_trips_without_quantum_stall() {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(1);
        let pipe_name = format!(
            r"\\.\pipe\CapyIO.RealtimeTest.{}.{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
        );
        let sid = crate::current_process_user_sid().expect("current SID");
        let sddl = format!("D:P(A;;GA;;;{sid})");
        let stop = Arc::new(AtomicBool::new(false));
        let server_stop = stop.clone();
        let server_name = pipe_name.clone();
        let (ready_tx, ready_rx) = mpsc::sync_channel(1);
        let server = thread::spawn(move || {
            let pipe = NamedPipe::create_exclusive(&server_name, &sddl)?;
            let _ = ready_tx.send(());
            let timer = HighResTimer::new();
            let mut connected = false;
            while !server_stop.load(Ordering::Acquire) {
                if !connected {
                    connected = pipe.try_connect()?;
                    if !connected {
                        if let Some(t) = timer.as_ref() {
                            t.sleep_micros(400);
                        } else {
                            thread::sleep(Duration::from_millis(1));
                        }
                        continue;
                    }
                }
                match pipe.peek_frame(Some((0x3246_5054, 86))) {
                    Ok(Some(0x3246_5054)) => {
                        let mut frame = [0u8; 86];
                        pipe.read_realtime_exact(&mut frame, timer.as_ref())?;
                        pipe.write_realtime_all(&[1], timer.as_ref())?;
                    }
                    Ok(Some(_)) => return Err("unexpected frame marker".into()),
                    Ok(None) => thread::yield_now(),
                    Err(_) if server_stop.load(Ordering::Acquire) => break,
                    Err(e) => return Err(e),
                }
            }
            Ok::<_, String>(())
        });
        ready_rx.recv().expect("server pipe created");

        let client =
            open_client_pipe(&pipe_name, Duration::from_secs(2)).expect("open client pipe");
        set_nonblocking(&client).expect("set client PIPE_NOWAIT");
        let timer = HighResTimer::new();
        let mut frame = [0u8; 86];
        frame[..4].copy_from_slice(&0x3246_5054_u32.to_le_bytes());

        let started = Instant::now();
        for seq in 0..125_u32 {
            frame[4..8].copy_from_slice(&seq.to_le_bytes());
            write_realtime_all(&client, &frame, Duration::from_secs(2), timer.as_ref())
                .expect("write realtime frame");
            let mut ack = [0u8; 1];
            read_realtime_exact(&client, &mut ack, Duration::from_secs(2), timer.as_ref())
                .expect("read realtime ack");
            assert_eq!(ack, [1]);
        }
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Release);
        drop(client);
        server.join().expect("server thread").expect("server clean");
        assert!(
            elapsed < Duration::from_millis(500),
            "125 realtime round-trips took {elapsed:?}, exceeding sub-frame budget"
        );
    }
}
