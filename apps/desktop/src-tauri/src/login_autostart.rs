//! Current-user startup registration. Only the Settings toggle calls the writer.
use std::{io, path::Path, ptr};
use windows_sys::Win32::{
    Foundation::{
        ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS,
        ERROR_UNSUPPORTED_TYPE,
    },
    System::Registry::{
        HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW,
    },
};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "CapyIO";
const MAX_COMMAND: usize = 260;

trait Registration {
    fn read(&self) -> io::Result<Option<Vec<u16>>>;
    fn write(&mut self, command: Option<&[u16]>) -> io::Result<()>;
}

fn command(path: &Path) -> io::Result<Vec<u16>> {
    let path = path
        .to_str()
        .filter(|s| !s.chars().any(|c| c == '"' || c.is_control()))
        .filter(|s| {
            let bytes = s.as_bytes();
            bytes.len() > 3
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && bytes[2] == b'\\'
                && s.to_ascii_lowercase().ends_with(".exe")
        })
        .ok_or_else(|| io::Error::other("startup requires an absolute local executable path"))?;
    let command = wide(&format!("\"{path}\" --node-host --tray"));
    if command.len() > MAX_COMMAND + 1 {
        return Err(io::Error::other(
            "startup command exceeds the Windows Run limit",
        ));
    }
    Ok(command)
}

fn current_command() -> io::Result<Vec<u16>> {
    let executable = std::env::current_exe()?.canonicalize()?;
    if !executable.is_file() {
        return Err(io::Error::other("CapyIO executable is unavailable"));
    }
    let path = executable
        .to_str()
        .ok_or_else(|| io::Error::other("startup executable path is not valid Unicode"))?;
    command(Path::new(path.strip_prefix(r"\\?\").unwrap_or(path)))
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

fn registered(backend: &impl Registration, expected: &[u16]) -> io::Result<bool> {
    Ok(backend.read()?.as_deref() == Some(expected))
}

fn set(backend: &mut impl Registration, value: Option<&[u16]>) -> io::Result<bool> {
    backend.write(value)?;
    if backend.read()?.as_deref() != value {
        return Err(io::Error::other("startup registration did not persist"));
    }
    Ok(value.is_some())
}

struct CurrentUserRun;
impl Registration for CurrentUserRun {
    fn read(&self) -> io::Result<Option<Vec<u16>>> {
        let mut data = [0u16; MAX_COMMAND + 1];
        let mut bytes = std::mem::size_of_val(&data) as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                wide(RUN_KEY).as_ptr(),
                wide(VALUE).as_ptr(),
                RRF_RT_REG_SZ,
                ptr::null_mut(),
                data.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match status {
            ERROR_SUCCESS => Ok(Some(data[..bytes as usize / 2].to_vec())),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND => Ok(None),
            ERROR_MORE_DATA | ERROR_UNSUPPORTED_TYPE => Ok(Some(Vec::new())),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }

    fn write(&mut self, command: Option<&[u16]>) -> io::Result<()> {
        let key = wide(RUN_KEY);
        let name = wide(VALUE);
        let status = unsafe {
            match command {
                Some(command) => RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    name.as_ptr(),
                    REG_SZ,
                    command.as_ptr().cast(),
                    std::mem::size_of_val(command) as u32,
                ),
                None => RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()),
            }
        };
        match status {
            ERROR_SUCCESS => Ok(()),
            ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND if command.is_none() => Ok(()),
            error => Err(io::Error::from_raw_os_error(error as i32)),
        }
    }
}

pub(super) fn get_login_autostart() -> Result<bool, String> {
    current_command()
        .and_then(|expected| registered(&CurrentUserRun, &expected))
        .map_err(|error| error.to_string())
}

pub(super) fn set_login_autostart(enabled: bool) -> Result<bool, String> {
    let value = enabled
        .then(current_command)
        .transpose()
        .map_err(|error| error.to_string())?;
    set(&mut CurrentUserRun, value.as_deref()).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Memory(Option<Vec<u16>>);
    impl Registration for Memory {
        fn read(&self) -> io::Result<Option<Vec<u16>>> {
            Ok(self.0.clone())
        }

        fn write(&mut self, command: Option<&[u16]>) -> io::Result<()> {
            self.0 = command.map(<[u16]>::to_vec);
            Ok(())
        }
    }

    #[test]
    fn opt_in_registers_exact_command_and_opt_out_is_idempotent() {
        let expected = command(Path::new(r"C:\Program Files\CapyIO\capyio-desktop.exe")).unwrap();
        assert_eq!(
            expected,
            wide(r#""C:\Program Files\CapyIO\capyio-desktop.exe" --node-host --tray"#)
        );
        let mut memory = Memory::default();
        assert!(!registered(&memory, &expected).unwrap());
        assert!(set(&mut memory, Some(&expected)).unwrap());
        assert!(registered(&memory, &expected).unwrap());
        assert!(!registered(&memory, &command(Path::new(r"C:\old.exe")).unwrap()).unwrap());
        for _ in 0..2 {
            assert!(!set(&mut memory, None).unwrap());
            assert_eq!(memory.read().unwrap(), None);
        }
    }

    #[test]
    fn refuses_relative_remote_malformed_and_overlong_paths() {
        for path in [
            "capyio.exe",
            r"C:capyio.exe",
            r"\\other\share\capyio.exe",
            r#"C:\bad".exe"#,
            r"C:\capyio.cmd",
        ] {
            assert!(command(Path::new(path)).is_err());
        }
        assert!(command(Path::new(&format!("C:\\{}.exe", "a".repeat(260)))).is_err());
    }
}
