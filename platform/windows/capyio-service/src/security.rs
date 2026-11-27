use windows_sys::Win32::{
    Foundation::{CloseHandle, LocalFree},
    Security::{
        Authorization::{ConvertSidToStringSidW, ConvertStringSidToSidW},
        GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::RemoteDesktop::ProcessIdToSessionId,
    System::Threading::{GetCurrentProcess, OpenProcessToken},
};

/// A numeric account SID suitable for a single-principal delegation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrokerPrincipal(String);

impl BrokerPrincipal {
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.len() > 184
            || !text
                .split('-')
                .skip(1)
                .all(|part| !part.is_empty() && part.bytes().all(|c| c.is_ascii_digit()))
            || !(text
                .strip_prefix("S-1-5-21-")
                .or_else(|| text.strip_prefix("S-1-12-1-"))
                .is_some_and(|account| account.split('-').count() == 4))
        {
            return Err("expected a single Windows account SID".into());
        }
        let wide: Vec<_> = text.encode_utf16().chain(Some(0)).collect();
        let mut sid = std::ptr::null_mut();
        // SAFETY: Windows validates a terminated string and returns a LocalAlloc SID.
        if unsafe { ConvertStringSidToSidW(wide.as_ptr(), &mut sid) } == 0 {
            return Err("invalid Windows account SID".into());
        }
        unsafe { LocalFree(sid) };
        Ok(Self(text.to_owned()))
    }

    pub(crate) fn pipe_sddl(&self) -> String {
        format!("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;{})", self.0)
    }

    pub(crate) fn camera_mapping_sddl(&self) -> String {
        format!(
            "D:P(A;;GA;;;SY)(A;;GR;;;LS)(A;;GR;;;AC)(A;;GA;;;{})S:(ML;;NW;;;LW)",
            self.0
        )
    }
}

pub fn verify_local_system_service_context() -> Result<(), String> {
    if current_process_user_sid()? != "S-1-5-18" {
        return Err("CapyIOBroker requires LocalSystem".into());
    }
    let mut session = u32::MAX;
    // SAFETY: the current process is live and session is writable.
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut session) } == 0 || session != 0 {
        return Err("CapyIOBroker requires Session 0".into());
    }
    Ok(())
}

pub fn current_process_user_sid() -> Result<String, String> {
    let mut token = std::ptr::null_mut();
    // SAFETY: token is an out parameter and is closed below after success.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) } == 0 {
        return Err("open Broker process token".to_owned());
    }
    let result = token_sid(token);
    unsafe { CloseHandle(token) };
    result
}

fn token_sid(token: windows_sys::Win32::Foundation::HANDLE) -> Result<String, String> {
    {
        let mut byte_length = 0_u32;
        unsafe {
            GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut byte_length);
        }
        if byte_length == 0 || byte_length > 64 * 1024 {
            return Err("invalid Broker token user size".to_owned());
        }
        let words = (byte_length as usize).div_ceil(std::mem::size_of::<usize>());
        let mut buffer = vec![0_usize; words];
        // SAFETY: the aligned buffer is at least byte_length bytes and token is live.
        if unsafe {
            GetTokenInformation(
                token,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                byte_length,
                &mut byte_length,
            )
        } == 0
        {
            return Err("read Broker token user".to_owned());
        }
        // SAFETY: successful TokenUser output starts with a valid TOKEN_USER.
        let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
        let mut sid_text = std::ptr::null_mut();
        if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid_text) } == 0 {
            return Err("format Broker token user SID".to_owned());
        }
        let sid = read_local_wide_string(sid_text);
        unsafe { LocalFree(sid_text.cast()) };
        sid
    }
}

impl BrokerPrincipal {
    pub(crate) fn delegation_acl(&self) -> String {
        format!("D:P(A;;GA;;;SY)(A;;0x100183;;;{})", self.0)
    }

    /// Identify the effective writer of the frame just read. Revert before device I/O.
    pub(crate) fn verify_writer(
        &self,
        pipe: windows_sys::Win32::Foundation::HANDLE,
    ) -> Result<(u32, i64), String> {
        use windows_sys::Win32::{
            Security::{RevertToSelf, TOKEN_STATISTICS, TokenSessionId, TokenStatistics},
            System::{
                Pipes::ImpersonateNamedPipeClient,
                Threading::{GetCurrentThread, OpenThreadToken},
            },
        };
        if unsafe { ImpersonateNamedPipeClient(pipe) } == 0 {
            return Err("identify broker client".into());
        }
        let mut token = std::ptr::null_mut();
        let opened = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut token) };
        // Continuing to serve under an unknown effective identity is unsafe.
        if unsafe { RevertToSelf() } == 0 {
            std::process::abort();
        }
        if opened == 0 {
            return Err("inspect client token".into());
        }
        let result = (|| {
            if token_sid(token)? != self.0 {
                return Err("broker principal mismatch".into());
            }
            let mut session = 0u32;
            let mut stats: TOKEN_STATISTICS = unsafe { std::mem::zeroed() };
            let mut used = 0;
            if unsafe {
                GetTokenInformation(
                    token,
                    TokenSessionId,
                    (&raw mut session).cast(),
                    4,
                    &mut used,
                )
            } == 0
                || matches!(session, 0 | u32::MAX)
                || unsafe {
                    GetTokenInformation(
                        token,
                        TokenStatistics,
                        (&raw mut stats).cast(),
                        size_of::<TOKEN_STATISTICS>() as u32,
                        &mut used,
                    )
                } == 0
            {
                return Err("interactive broker logon required".into());
            }
            Ok((
                session,
                (i64::from(stats.AuthenticationId.HighPart) << 32)
                    | i64::from(stats.AuthenticationId.LowPart),
            ))
        })();
        unsafe { CloseHandle(token) };
        result
    }
}

fn read_local_wide_string(value: *const u16) -> Result<String, String> {
    let mut length = 0_usize;
    // SAFETY: callers provide a terminated LocalAlloc string.
    while unsafe { *value.add(length) } != 0 {
        length += 1;
        if length > 184 {
            return Err("Broker token user SID is outside bounds".to_owned());
        }
    }
    String::from_utf16(unsafe { std::slice::from_raw_parts(value, length) })
        .map_err(|_| "Broker token user SID is invalid".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACE_HEADER, ACL, Authorization::SDDL_REVISION_1, GetAce,
        GetSecurityDescriptorDacl, PSECURITY_DESCRIPTOR,
    };

    #[test]
    fn camera_mapping_sddl_grants_read_only_app_container_and_low_integrity() {
        let principal = BrokerPrincipal::parse("S-1-5-21-100-200-300-1001").expect("valid SID");
        let sddl = principal.camera_mapping_sddl();
        assert!(sddl.contains("(A;;GR;;;LS)"));
        assert!(sddl.contains("(A;;GR;;;AC)"));
        assert!(sddl.contains("(A;;GA;;;S-1-5-21-100-200-300-1001)"));
        assert!(sddl.ends_with("S:(ML;;NW;;;LW)"));

        let wide: Vec<_> = sddl.encode_utf16().chain(Some(0)).collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        assert_ne!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            },
            0
        );
        let mut present = 0;
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = 0;
        assert_ne!(
            unsafe { GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) },
            0
        );
        assert_ne!(present, 0);
        assert!(!dacl.is_null());
        let ace_count = unsafe { (*dacl).AceCount };
        assert_eq!(ace_count, 4);
        let mut read_only_sids = Vec::new();
        for index in 0..u32::from(ace_count) {
            let mut ace_ptr = std::ptr::null_mut();
            assert_ne!(unsafe { GetAce(dacl, index, &mut ace_ptr) }, 0);
            let header = unsafe { &*(ace_ptr.cast::<ACE_HEADER>()) };
            assert_eq!(header.AceType, 0);
            let allowed = unsafe { &*(ace_ptr.cast::<ACCESS_ALLOWED_ACE>()) };
            let sid_ptr = (&raw const allowed.SidStart).cast_mut().cast();
            let mut sid_wide = std::ptr::null_mut();
            assert_ne!(unsafe { ConvertSidToStringSidW(sid_ptr, &mut sid_wide) }, 0);
            let sid = read_local_wide_string(sid_wide).expect("valid ACE SID");
            unsafe { LocalFree(sid_wide.cast()) };
            if sid == "S-1-5-19" || sid == "S-1-15-2-1" {
                assert_eq!(
                    allowed.Mask & 0x7000_0000,
                    0,
                    "{sid} must not receive write/all"
                );
                assert_ne!(allowed.Mask & 0x8000_0000, 0, "{sid} must receive read");
                read_only_sids.push(sid);
            } else {
                assert!(sid == "S-1-5-18" || sid == "S-1-5-21-100-200-300-1001");
            }
        }
        unsafe { LocalFree(sd) };
        assert_eq!(read_only_sids, vec!["S-1-5-19", "S-1-15-2-1"]);
    }
}
