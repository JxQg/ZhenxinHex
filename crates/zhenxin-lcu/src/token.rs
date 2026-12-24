#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AuthError {
    #[error("未检测到客户端")]
    NotRunning,
    #[error("无权读取客户端信息")]
    AccessDenied,
    #[error("{0}")]
    Other(String),
}

#[derive(Clone)]
pub struct Credentials {
    pub(crate) port: u16,
    pub(crate) token: String,
}

#[cfg(any(windows, test))]
fn credentials(port: &str, token: &str) -> Option<Credentials> {
    let port = port.parse::<u16>().ok()?;
    (port != 0 && !token.is_empty()).then(|| Credentials {
        port,
        token: token.into(),
    })
}

#[cfg(any(windows, test))]
fn parse_command_line(line: &str) -> Option<Credentials> {
    use regex::Regex;
    use std::sync::LazyLock;
    static FLAGS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?:^|\s)"?--(app-port|remoting-auth-token)="?([^"\s]+)"?"#).unwrap()
    });
    let mut port = String::new();
    let mut token = String::new();
    for caps in FLAGS.captures_iter(line) {
        if &caps[1] == "app-port" {
            port = caps[2].into();
        } else {
            token = caps[2].into();
        }
    }
    credentials(&port, &token)
}

#[cfg(any(windows, test))]
fn parse_lockfile(text: &str) -> Option<Credentials> {
    let fields: Vec<_> = text.trim().split(':').collect();
    match fields.as_slice() {
        [_, _, port, token, "https"] => credentials(port, token),
        _ => None,
    }
}

#[cfg(not(windows))]
pub fn get_auth() -> Result<Credentials, AuthError> {
    Err(AuthError::NotRunning)
}

#[cfg(windows)]
pub use windows::get_auth;

#[cfg(windows)]
mod windows {
    use super::{parse_command_line, parse_lockfile, AuthError, Credentials};
    use ntapi::ntpsapi::{NtQueryInformationProcess, ProcessCommandLineInformation};
    use std::{io, mem, path::PathBuf, slice};
    use winapi::{
        shared::ntdef::UNICODE_STRING,
        um::{
            handleapi::{CloseHandle, INVALID_HANDLE_VALUE},
            processthreadsapi::OpenProcess,
            tlhelp32::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            winbase::QueryFullProcessImageNameW,
            winnt::{HANDLE, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };

    struct Handle(HANDLE);
    impl Drop for Handle {
        fn drop(&mut self) {
            // SAFETY: only valid, owned handles are wrapped and each is closed once.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }

    fn failure() -> AuthError {
        let e = io::Error::last_os_error();
        if e.kind() == io::ErrorKind::PermissionDenied {
            AuthError::AccessDenied
        } else {
            AuthError::Other(e.to_string())
        }
    }

    fn command(handle: &Handle) -> Option<Credentials> {
        // ULONG_PTR alignment also accommodates the UNICODE_STRING header.
        let mut storage = vec![0_usize; 32768];
        let mut size = 0;
        // SAFETY: the buffer is writable, sized in bytes, and lives through decoding.
        unsafe {
            let status = NtQueryInformationProcess(
                handle.0,
                ProcessCommandLineInformation,
                storage.as_mut_ptr().cast(),
                mem::size_of_val(storage.as_slice()) as u32,
                &mut size,
            );
            if status != 0 || (size as usize) < mem::size_of::<UNICODE_STRING>() {
                return None;
            }
            let text = &*storage.as_ptr().cast::<UNICODE_STRING>();
            let start = text.Buffer as usize;
            let base = storage.as_ptr() as usize;
            let len = usize::from(text.Length);
            if start < base
                || start & 1 != 0
                || len & 1 != 0
                || start.checked_add(len)? > base + mem::size_of_val(storage.as_slice())
            {
                return None;
            }
            parse_command_line(&String::from_utf16_lossy(slice::from_raw_parts(
                text.Buffer,
                len / 2,
            )))
        }
    }

    fn inspect(pid: u32) -> Result<Credentials, AuthError> {
        // SAFETY: query-only access, owned handle and a bounded UTF-16 output buffer.
        unsafe {
            let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if raw.is_null() {
                return Err(failure());
            }
            let handle = Handle(raw);
            if let Some(auth) = command(&handle) {
                return Ok(auth);
            }
            let mut path = vec![0_u16; 32768];
            let mut len = path.len() as u32;
            if QueryFullProcessImageNameW(handle.0, 0, path.as_mut_ptr(), &mut len) == 0 {
                return Err(failure());
            }
            let mut path = PathBuf::from(String::from_utf16_lossy(&path[..len as usize]));
            path.set_file_name("lockfile");
            let file = std::fs::read_to_string(path).map_err(|e| match e.kind() {
                io::ErrorKind::PermissionDenied => AuthError::AccessDenied,
                _ => AuthError::Other(e.to_string()),
            })?;
            parse_lockfile(&file).ok_or_else(|| AuthError::Other("lockfile 格式异常".into()))
        }
    }

    pub fn get_auth() -> Result<Credentials, AuthError> {
        // SAFETY: Toolhelp populates the initialized entry while the snapshot is alive.
        unsafe {
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if raw == INVALID_HANDLE_VALUE {
                return Err(failure());
            }
            let snapshot = Handle(raw);
            let mut entry: PROCESSENTRY32W = mem::zeroed();
            entry.dwSize = mem::size_of_val(&entry) as u32;
            let mut present = Process32FirstW(snapshot.0, &mut entry);
            let mut error = AuthError::NotRunning;
            while present != 0 {
                let end = entry
                    .szExeFile
                    .iter()
                    .position(|&v| v == 0)
                    .unwrap_or(entry.szExeFile.len());
                if String::from_utf16_lossy(&entry.szExeFile[..end])
                    .eq_ignore_ascii_case("LeagueClientUx.exe")
                {
                    match inspect(entry.th32ProcessID) {
                        Ok(auth) => return Ok(auth),
                        Err(e) => error = e,
                    }
                }
                present = Process32NextW(snapshot.0, &mut entry);
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_local_credentials() {
        let c = parse_command_line(r#"client "--app-port=1234" --remoting-auth-token="a-b_=""#)
            .unwrap();
        assert_eq!(c.port, 1234);
        assert_eq!(c.token, "a-b_=");
        assert!(parse_command_line("--app-port=1").is_none());
        assert_eq!(
            parse_lockfile("LeagueClient:42:1234:abc:https\n")
                .unwrap()
                .token,
            "abc"
        );
        for invalid in ["", "a:2:65536:x:https", "a:2:3::https", "a:2:3:x:http"] {
            assert!(parse_lockfile(invalid).is_none());
        }
    }
}
