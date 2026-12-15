//! 원격 게이트웨이(`paddock-remote`)를 앱과 분리된 프로세스로 띄운다.
//!
//! 앱 창을 닫아도 데몬과 함께 살아남아 폰에서 계속 접속할 수 있게 한다(`daemon_launch`와 같은 규칙).
use std::io;
use std::path::{Path, PathBuf};

/// 앱 실행 파일 옆의 원격 게이트웨이 실행 파일 경로.
pub fn sibling_remote_exe() -> io::Result<PathBuf> {
    Ok(std::env::current_exe()?.with_file_name(format!("paddock-remote{}", std::env::consts::EXE_SUFFIX)))
}

/// 원격 게이트웨이를 `--https-port <포트>`로 분리 실행한다.
pub fn launch_remote(
    exe: &Path,
    https_port: u16,
) -> io::Result<u32> {
    let port_arg = https_port.to_string();
    #[cfg(windows)]
    let pid = windows::launch(exe, &["--https-port", &port_arg])?;
    #[cfg(unix)]
    let pid = unix::launch(exe, &["--https-port", &port_arg])?;
    Ok(pid)
}

/// 게이트웨이 실행 파일로 소유 기록이 가리키는 `tailscale serve` 항목을 거두는 일(`--release-serve`)을 끝까지 기다린다.
///
/// 거뒀거나 거둘 것이 없으면 `Ok(true)`, 거두지 못해 기록이 남았으면 `Ok(false)`다. 호출한 쪽은 기록 파일이 있을 때만 부른다.
pub fn release_serve(exe: &Path) -> io::Result<bool> {
    let mut command = std::process::Command::new(exe);
    command
        .arg("--release-serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let status = command.status()?;
    Ok(status.success())
}

#[cfg(windows)]
mod windows {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null;

    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED};
    use windows_sys::Win32::System::Threading::{
        CREATE_BREAKAWAY_FROM_JOB, CREATE_NEW_PROCESS_GROUP, CreateProcessW, DETACHED_PROCESS, PROCESS_INFORMATION,
        STARTUPINFOW,
    };

    pub fn launch(
        exe: &Path,
        args: &[&str],
    ) -> std::io::Result<u32> {
        let base_flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        match create_process(exe, args, base_flags | CREATE_BREAKAWAY_FROM_JOB) {
            Ok(pid) => Ok(pid),
            Err(error) if error.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
                create_process(exe, args, base_flags)
            }
            Err(error) => Err(error),
        }
    }

    fn create_process(
        exe: &Path,
        args: &[&str],
        flags: u32,
    ) -> std::io::Result<u32> {
        let mut command_line = format!("\"{}\"", exe.display());
        for arg in args {
            command_line.push(' ');
            command_line.push_str(arg);
        }
        let mut wide: Vec<u16> = OsString::from(command_line).encode_wide().chain(Some(0)).collect();
        // SAFETY: 구조체는 0으로 채워 쓰고, 명령줄 버퍼는 호출이 끝날 때까지 살아 있다.
        unsafe {
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
            let mut info: PROCESS_INFORMATION = std::mem::zeroed();
            let created = CreateProcessW(
                null(),
                wide.as_mut_ptr(),
                null(),
                null(),
                0,
                flags,
                null(),
                null(),
                &startup,
                &mut info,
            );
            if created == 0 {
                Err(std::io::Error::last_os_error())
            } else {
                CloseHandle(info.hThread);
                CloseHandle(info.hProcess);
                Ok(info.dwProcessId)
            }
        }
    }
}

#[cfg(unix)]
mod unix {
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Command, Stdio};

    pub fn launch(
        exe: &Path,
        args: &[&str],
    ) -> std::io::Result<u32> {
        let mut command = Command::new(exe);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
        let mut child = command.spawn()?;
        let pid = child.id();
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sibling_remote_exe_is_beside_the_app() {
        let exe = sibling_remote_exe().unwrap();
        assert_eq!(exe.parent(), std::env::current_exe().unwrap().parent());
        assert!(exe.file_name().unwrap().to_string_lossy().starts_with("paddock-remote"));
    }
}
