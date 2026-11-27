use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::{
    System::Power::{
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, PowerRegisterSuspendResumeNotification,
        PowerUnregisterSuspendResumeNotification,
    },
    UI::WindowsAndMessaging::{DEVICE_NOTIFY_CALLBACK, PBT_APMRESUMEAUTOMATIC, PBT_APMSUSPEND},
};

// This is a machine power observation. The OS callback performs no resource I/O.
static GENERATION: AtomicU64 = AtomicU64::new(0);
unsafe extern "system" fn changed(
    _: *const core::ffi::c_void,
    event: u32,
    _: *const core::ffi::c_void,
) -> u32 {
    if matches!(event, PBT_APMSUSPEND | PBT_APMRESUMEAUTOMATIC) {
        let _ = GENERATION.fetch_update(Ordering::AcqRel, Ordering::Acquire, |g| g.checked_add(1));
    }
    0
}
pub(crate) fn generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}
pub(super) struct Subscription(isize);
impl Subscription {
    pub(super) fn register() -> Result<Self, String> {
        let mut parameters = DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
            Callback: Some(changed),
            Context: std::ptr::null_mut(),
        };
        let mut handle = std::ptr::null_mut();
        let error = unsafe {
            PowerRegisterSuspendResumeNotification(
                DEVICE_NOTIFY_CALLBACK,
                (&raw mut parameters).cast(),
                &mut handle,
            )
        };
        if error != 0 {
            return Err(format!("register workstation power notifications: {error}"));
        }
        Ok(Self(handle as isize))
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        unsafe {
            PowerUnregisterSuspendResumeNotification(self.0);
        }
    }
}
