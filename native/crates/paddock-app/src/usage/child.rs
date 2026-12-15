//! 사용량 조회가 띄우는 자식 프로세스의 공통 부분: 띄우기, 수명·정리, 상한 있는 줄 읽기, 계정 폴더별 캐시·동시 요청 합치기.
//!
//! Codex·Antigravity 조회기가 함께 쓴다. 앱이 끝날 때 남은 자식은 `terminate_all`이 끝낸다.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use paddock_core::codex_usage::{Invocation, LookupFailed};
use paddock_core::usage_model::Reading;

use crate::app_log;

/// 지금 돌고 있는 조회의 자식 프로세스: 앱이 끝날 때 남기지 않으려고 쥔다.
pub static RUNNING: Mutex<Vec<(u32, bool, bool)>> = Mutex::new(Vec::new());

/// 앱이 끝날 때 `RUNNING`의 자식을 끝내기 전에 먼저 띄울 명령: (그 자식의 pid, 명령).
/// `wsl.exe`를 끝내도 WSL 안에 남는 프로세스를, WSL 안에서 끝내는 명령이 여기에 든다.
pub static STOP_FIRST: Mutex<Vec<(u32, Invocation)>> = Mutex::new(Vec::new());

/// 같은 계정 폴더의 동시 요청이 기다리는 결과 칸.
type Slot = Arc<(Mutex<Option<Result<Reading, LookupFailed>>>, Condvar)>;

/// 계정 폴더별 동시 요청 합치기와 TTL 캐시.
#[derive(Default)]
pub struct LookupCache {
    cached: Mutex<BTreeMap<String, (Instant, Reading)>>,
    pending: Mutex<BTreeMap<String, Slot>>,
}

impl LookupCache {
    /// 캐시를 비워 다음 조회가 CLI에서 최신 한도를 바로 읽게 한다(다시 시도).
    pub fn clear(&self) {
        if let Ok(mut cache) = self.cached.lock() {
            cache.clear();
        }
    }

    /// `ttl_seconds` 안의 성공 값은 캐시에서 돌려주고, 같은 키를 읽는 중이면 그 결과를 기다리며, 아니면 `fetch`를 한 번 실행한다.
    pub fn get_or_fetch(
        &self,
        key: &str,
        now: Instant,
        ttl_seconds: u64,
        fetch: impl FnOnce() -> Result<Reading, LookupFailed>,
    ) -> Result<Reading, LookupFailed> {
        let cached = self.cached.lock().ok().and_then(|cache| {
            cache
                .get(key)
                .filter(|(read_at, _)| now.duration_since(*read_at).as_secs() < ttl_seconds)
                .map(|(_, value)| value.clone())
        });
        match cached {
            Some(value) => Ok(value),
            None => self.fetch_uncached(key, now, fetch),
        }
    }

    fn fetch_uncached(
        &self,
        key: &str,
        now: Instant,
        fetch: impl FnOnce() -> Result<Reading, LookupFailed>,
    ) -> Result<Reading, LookupFailed> {
        let (slot, leader) = {
            let mut pending = self.pending.lock().map_err(|_| LookupFailed)?;
            match pending.get(key) {
                Some(slot) => (slot.clone(), false),
                None => {
                    let slot: Slot = Arc::new((Mutex::new(None), Condvar::new()));
                    pending.insert(key.to_string(), slot.clone());
                    (slot, true)
                }
            }
        };
        if leader {
            let result = fetch();
            if let (Ok(value), Ok(mut cache)) = (&result, self.cached.lock()) {
                cache.insert(key.to_string(), (now, value.clone()));
            }
            if let Ok(mut pending) = self.pending.lock() {
                pending.remove(key);
            }
            if let Ok(mut filled) = slot.0.lock() {
                *filled = Some(result.clone());
            }
            slot.1.notify_all();
            result
        } else {
            let (lock, signal) = &*slot;
            let mut filled = lock.lock().map_err(|_| LookupFailed)?;
            while filled.is_none() {
                filled = signal.wait(filled).map_err(|_| LookupFailed)?;
            }
            filled.clone().unwrap_or(Err(LookupFailed))
        }
    }
}

/// 표준 출력 읽기 스레드가 보내는 조각.
pub enum OutputChunk {
    Line(String),
    /// 출력이 끝났다.
    End,
    /// 출력이 바이트 상한을 넘었다.
    TooLarge,
}

/// 자식의 표준 출력을 바이트 상한(`n_limit`) 안에서 한 줄씩 읽어 채널로 보낸다.
/// 줄바꿈 없이 큰 출력이 와도 상한 + 1바이트에서 멈춰 메모리에 쌓이지 않게 한다.
pub fn spawn_line_reader(
    stdout: ChildStdout,
    n_limit: usize,
) -> Receiver<OutputChunk> {
    let (chunks, received) = mpsc::channel::<OutputChunk>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut n_bytes = 0;
        loop {
            let mut line = Vec::new();
            let room = (n_limit + 1 - n_bytes) as u64;
            match (&mut reader).take(room).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => {
                    let _ = chunks.send(OutputChunk::End);
                    break;
                }
                Ok(n_read) => {
                    n_bytes += n_read;
                    if n_bytes > n_limit {
                        let _ = chunks.send(OutputChunk::TooLarge);
                        break;
                    }
                    let text = String::from_utf8_lossy(&line).trim_end().to_string();
                    if chunks.send(OutputChunk::Line(text)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    received
}

/// 조회용 자식 프로세스를 띄워 `interact`를 실행하고, 끝난 뒤 스스로 종료하지 않으면 이 조회가 만든 프로세스(트리)만 정리한다.
pub fn run_child(
    invocation: &Invocation,
    cleanup: Duration,
    start_failed_log: &str,
    interact: impl FnOnce(&mut Child) -> Result<Reading, LookupFailed>,
) -> Result<Reading, LookupFailed> {
    let mut child = spawn(invocation).map_err(|_| {
        app_log::event(start_failed_log);
        LookupFailed
    })?;
    let pid = child.id();
    if let Ok(mut running) = RUNNING.lock() {
        running.push((pid, invocation.own_process_group, invocation.kill_tree));
    }
    let outcome = interact(&mut child);
    drop(child.stdin.take());
    let deadline = Instant::now() + cleanup;
    let mut ended = false;
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            ended = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if !ended {
        // 먼저 트리(프로세스 그룹)를 끝내고 기다린 뒤에 직접 자식을 거둔다.
        kill_process(pid, invocation.own_process_group, invocation.kill_tree);
        let _ = child.kill();
        let _ = child.wait();
    } else if invocation.own_process_group {
        // 자식은 끝났어도 같은 프로세스 그룹에 남은 손자가 없게 한다.
        kill_process(pid, true, false);
    }
    if let Ok(mut running) = RUNNING.lock() {
        running.retain(|(running_pid, _, _)| *running_pid != pid);
    }
    outcome
}

/// 앱이 끝날 때 아직 도는 조회의 자식 프로세스를 끝낸다.
pub fn terminate_all() {
    // 띄우기만 하고 기다리지 않는다. 이 명령은 앱이 끝난 뒤에도 스스로 끝까지 돈다.
    let commands = STOP_FIRST.lock().map(|mut list| std::mem::take(&mut *list)).unwrap_or_default();
    for (_, command) in commands {
        let _ = spawn(&command);
    }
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
