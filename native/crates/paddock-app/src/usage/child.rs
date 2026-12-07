//! 사용량 조회가 띄우는 자식 프로세스의 공통 부분: 띄우기, 이 조회가 만든 프로세스(트리)만 끝내기, 도는 목록 쥐기.
//!
//! Codex·Antigravity 조회기가 함께 쓴다. 앱이 끝날 때 남은 자식은 `terminate_all`이 끝낸다.
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use paddock_core::codex_usage::Invocation;

/// 지금 돌고 있는 조회의 자식 프로세스: 앱이 끝날 때 남기지 않으려고 쥔다.
pub static RUNNING: Mutex<Vec<(u32, bool, bool)>> = Mutex::new(Vec::new());

/// 앱이 끝날 때 아직 도는 조회의 자식 프로세스를 끝낸다.
pub fn terminate_all() {
    let running: Vec<(u32, bool, bool)> = RUNNING.lock().map(|list| list.clone()).unwrap_or_default();
    for (pid, own_process_group, kill_tree) in running {
        kill_process(pid, own_process_group, kill_tree);
    }
}

/// 이 조회가 만든 프로세스(트리)만 강제로 끝낸다.
pub fn kill_process(
    pid: u32,
    own_process_group: bool,
    kill_tree: bool,
) {
    #[cfg(unix)]
    {
        let _ = kill_tree;
        let target = if own_process_group { -(pid as i32) } else { pid as i32 };
        // SAFETY: 이 조회가 직접 띄운 자식의 pid(또는 그 프로세스 그룹)에만 신호를 보낸다.
        unsafe {
            libc::kill(target, libc::SIGKILL);
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = own_process_group;
        // 끝날 때까지 기다린다: 부모(PowerShell 등)를 먼저 죽이면 taskkill이 트리를 찾지 못해 손자가 남는다.
        // `/T`는 이 조회가 만든 프로세스 트리만, `kill_tree`가 아니면 그 프로세스 하나만 끝낸다.
        let mut arguments = vec!["/PID".to_string(), pid.to_string()];
        if kill_tree {
            arguments.push("/T".to_string());
        }
        arguments.push("/F".to_string());
        let _ = Command::new("taskkill.exe")
            .args(&arguments)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .status();
    }
}

pub fn spawn(invocation: &Invocation) -> std::io::Result<Child> {
    let mut command = Command::new(&invocation.program);
    command.args(&invocation.args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    if let Some(cwd) = &invocation.cwd {
        command.current_dir(cwd);
    }
    for name in &invocation.env_remove {
        command.env_remove(name);
    }
    for (name, value) in &invocation.env_set {
        command.env(name, value);
    }
    #[cfg(unix)]
    if invocation.own_process_group {
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    command.spawn()
}
