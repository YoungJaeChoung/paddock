//! Antigravity CLI에게 계정 한도를 묻는 일: `agy usage --json`을 자식 프로세스로 한 번 띄워 출력의 JSON 한 줄을 읽는다.
//!
//! 조회 하나는 작업 스레드에서 도는 짧은 수명(최대 20초)의 자식 프로세스다. 출력은 1 MB까지만 받고, JSON 줄을 받으면 읽기를 멈추고
//! CLI가 스스로 끝나기를 1초 기다린 뒤 안 끝났으면 이 조회가 만든 프로세스(그룹)만 강제로 끝낸다. 앱이 끝날 때 남은 자식도 끝낸다.
//! 같은 계정 폴더의 동시 요청은 하나로 합치고, 성공한 값은 5분 동안 다시 쓴다. 실패 사유는 CLI의 원문을 담지 않는다.
//! 그 폴더로 CLI를 연 적이 없으면(`antigravity-cli` 폴더가 없으면) 프로세스를 띄우지 않고 빈 읽기 결과를 돌려준다 —
//! 조회가 계정 폴더를 만들지 않게 하고, Antigravity를 안 쓰는 사용자에게 5초짜리 프로세스를 띄우지 않는다.
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use paddock_core::agy_usage::{AgyEnv, AgyUsage, agy_usage_command, agy_usage_reading};
use paddock_core::codex_usage::{Invocation, LookupFailed};
use paddock_core::usage_model::Reading;

use super::child::{RUNNING, kill_process, spawn};
use crate::app_log;

/// 조회 시간 제한. 운영 값은 `AgyUsage`의 상수다.
#[derive(Clone, Copy, Debug)]
struct Timing {
    timeout: Duration,
    cleanup: Duration,
    /// 표준 출력이 이 바이트 수를 넘으면 조회를 실패로 끝낸다(줄바꿈이 없어도 센다).
    n_output_bytes: usize,
}

impl Default for Timing {
    fn default() -> Self {
        Self { timeout: AgyUsage::TIMEOUT, cleanup: AgyUsage::CLEANUP, n_output_bytes: AgyUsage::N_OUTPUT_BYTES }
    }
}

/// 같은 계정 폴더의 동시 요청이 기다리는 결과 칸.
type Slot = Arc<(Mutex<Option<Result<Reading, LookupFailed>>>, Condvar)>;

/// 조회기: 계정 폴더별 합치기와 5분 캐시를 쥔다.
#[derive(Default)]
pub struct AgyReader {
    cached: Mutex<BTreeMap<String, (Instant, Reading)>>,
    pending: Mutex<BTreeMap<String, Slot>>,
    timing: Timing,
}

impl AgyReader {
    #[cfg(all(test, unix))]
    fn with_timing(
        timeout: Duration,
        cleanup: Duration,
    ) -> Self {
        Self { timing: Timing { timeout, cleanup, ..Timing::default() }, ..Self::default() }
    }

    #[cfg(all(test, unix))]
    fn with_output_limit(n_output_bytes: usize) -> Self {
        Self { timing: Timing { n_output_bytes, ..Timing::default() }, ..Self::default() }
    }

    /// 계정 폴더(`env`)의 한도를 읽는다. 5분 안의 성공 값은 그대로 쓰고, 같은 폴더를 읽는 중이면 그 결과를 기다린다.
    /// 폴더로 CLI를 연 적이 없으면 프로세스 없이 창이 없는 읽기 결과다.
    pub fn read(
        &self,
        env: &AgyEnv,
    ) -> Result<Reading, LookupFailed> {
        self.read_at(env, Instant::now())
    }

    fn read_at(
        &self,
        env: &AgyEnv,
        now: Instant,
    ) -> Result<Reading, LookupFailed> {
        if Path::new(&env.data_dir).is_dir() {
            let key = env.cache_key();
            let cached = self.cached.lock().ok().and_then(|cache| {
                cache
                    .get(&key)
                    .filter(|(read_at, _)| now.duration_since(*read_at).as_secs() < AgyUsage::CACHE_SECONDS)
                    .map(|(_, value)| value.clone())
            });
            match cached {
                Some(value) => Ok(value),
                None => self.read_uncached(env, &key, now),
            }
        } else {
            Ok(Reading::default())
        }
    }

    /// 캐시에 없는 폴더를 읽는다: 같은 폴더를 읽는 중이면 그 결과를 기다리고, 아니면 이 호출이 CLI를 띄운다.
    fn read_uncached(
        &self,
        env: &AgyEnv,
        key: &str,
        now: Instant,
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
            let result = run_lookup(&agy_usage_command(env, cfg!(windows)), self.timing);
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

/// 표준 출력 읽기 스레드가 보내는 것.
enum Chunk {
    Line(String),
    /// 출력이 끝났다.
    End,
    /// 출력이 상한을 넘었다.
    TooLarge,
}

/// 조회 하나를 돈다: 프로세스를 띄워 JSON 줄(또는 출력 끝)까지 읽고 끝낸다. 시간 제한·출력 상한을 넘기면 실패다.
fn run_lookup(
    invocation: &Invocation,
    timing: Timing,
) -> Result<Reading, LookupFailed> {
    let mut child = spawn(invocation).map_err(|_| {
        app_log::event("agy usage: could not start the CLI");
        LookupFailed
    })?;
    let pid = child.id();
    if let Ok(mut running) = RUNNING.lock() {
        running.push((pid, invocation.own_process_group, invocation.kill_tree));
    }
    // 이 조회는 입력을 쓰지 않는다. 처음부터 닫아 CLI가 입력을 기다리지 않게 한다.
    drop(child.stdin.take());
    let outcome = read_output(&mut child, timing);
    let deadline = Instant::now() + timing.cleanup;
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
        // 자식은 끝났어도 같은 프로세스 그룹에 남은 손자(갱신 확인 프로세스 등)가 없게 한다.
        kill_process(pid, true, false);
    }
    if let Ok(mut running) = RUNNING.lock() {
        running.retain(|(running_pid, _, _)| *running_pid != pid);
    }
    outcome
}

/// 자식의 표준 출력을 읽어 한도 창으로 바꾼다. JSON 줄을 받으면 거기서 멈추고, 아니면 출력이 끝날 때까지 읽는다.
fn read_output(
    child: &mut std::process::Child,
    timing: Timing,
) -> Result<Reading, LookupFailed> {
    let stdout = child.stdout.take().ok_or(LookupFailed)?;
    let (chunks, received) = mpsc::channel::<Chunk>();
    let n_limit = timing.n_output_bytes;
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut n_bytes = 0;
        loop {
            // 상한을 넘는 한 바이트까지만 읽는다: 줄바꿈 없이 큰 출력이 와도 메모리에 상한 넘게 쌓지 않는다.
            let mut line = Vec::new();
            let room = (n_limit + 1 - n_bytes) as u64;
            match (&mut reader).take(room).read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => {
                    let _ = chunks.send(Chunk::End);
                    break;
                }
                Ok(n_read) => {
                    n_bytes += n_read;
                    if n_bytes > n_limit {
                        let _ = chunks.send(Chunk::TooLarge);
                        break;
                    }
                    let text = String::from_utf8_lossy(&line).trim_end().to_string();
                    if chunks.send(Chunk::Line(text)).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let deadline = Instant::now() + timing.timeout;
    let mut output = String::new();
    let mut readable = true;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(remaining) {
            Ok(Chunk::Line(line)) => {
                let is_json = line.trim_start().starts_with('{');
                output.push_str(&line);
                output.push('\n');
                if is_json {
                    break;
                }
            }
            Ok(Chunk::End) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(Chunk::TooLarge) => {
                readable = false;
                break;
            }
            Err(RecvTimeoutError::Timeout) => {
                app_log::event("agy usage: the CLI did not answer in time");
                readable = false;
                break;
            }
        }
    }
    if readable { agy_usage_reading(&output, chrono::Utc::now().timestamp()) } else { Err(LookupFailed) }
}

#[cfg(all(test, unix))]
mod tests {
    use std::path::Path;

    use paddock_core::agent_account::Runtime;

    use super::*;
    use crate::test_support::TempHome;

    const SAMPLE: &str = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"All","buckets":[{"id":"w","name":"Weekly","window":"weekly","remaining_fraction":0.99,"reset_time":"2026-12-13T12:07:31Z"}]}]}}}"#;

    /// 가짜 `agy`가 든 폴더를 임시 홈의 `.profile`로 PATH 맨 앞에 둔다. 조회는 로그인 셸로 뜨므로 시스템 설정이 PATH를 다시 쓴 뒤에
    /// 사용자 설정(`.profile`)이 더해지는 실제 순서를 따른다.
    struct FakeAgy {
        _dir: tempfile::TempDir,
    }

    impl FakeAgy {
        fn install(
            home: &TempHome,
            script: &str,
        ) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let file = dir.path().join("agy");
            std::fs::write(&file, script).unwrap();
            std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
            std::fs::write(
                home.dir.path().join(".profile"),
                format!("export PATH='{}':\"$PATH\"\n", dir.path().display()),
            )
            .unwrap();
            Self { _dir: dir }
        }
    }

    /// 받은 인자·환경을 파일에 남기고 JSON 한 줄을 찍는 가짜 `agy`.
    fn answering(
        seen: &Path,
        pid_file: &Path,
    ) -> String {
        format!(
            "#!/bin/bash\necho $$ > '{pid}'\necho \"args=$*\" >> '{seen}'\necho \"key=${{GEMINI_API_KEY-unset}}\" >> '{seen}'\necho '{sample}'\n",
            pid = pid_file.display(),
            seen = seen.display(),
            sample = SAMPLE
        )
    }

    /// 가짜 `agy`가 쓸 계정 폴더: `antigravity-cli`가 있는 폴더.
    fn env(folder: &Path) -> AgyEnv {
        std::fs::create_dir_all(folder.join("antigravity-cli")).unwrap();
        AgyEnv {
            runtime: Runtime::Native,
            wsl_distribution: None,
            gemini_dir: Some(folder.to_string_lossy().into_owned()),
            data_dir: folder.join("antigravity-cli").to_string_lossy().into_owned(),
        }
    }

    fn alive(pid_file: &Path) -> bool {
        std::fs::read_to_string(pid_file)
            .ok()
            .and_then(|text| text.trim().parse::<i32>().ok())
            // SAFETY: 신호 0은 프로세스가 있는지만 묻는다.
            .is_some_and(|pid| unsafe { libc::kill(pid, 0) } == 0)
    }

    fn wait_gone(pid_file: &Path) -> bool {
        let end = Instant::now() + Duration::from_secs(5);
        while alive(pid_file) && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        !alive(pid_file)
    }

    #[test]
    fn test_au_a_lookup_reads_the_week_window_asks_with_the_folder_argument_and_drops_the_api_key() {
        let home = TempHome::new();
        let work = home.dir.path().join("work");
        let (seen, pid_file) = (work.join("seen"), work.join("pid"));
        std::fs::create_dir_all(&work).unwrap();
        let _fake = FakeAgy::install(&home, &answering(&seen, &pid_file));
        let folder = work.join("a b");
        // SAFETY: TempHome이 환경 잠금을 쥐고 있다.
        unsafe { std::env::set_var("GEMINI_API_KEY", "synthetic-selector-value") };
        let result = AgyReader::default().read(&env(&folder));
        unsafe { std::env::remove_var("GEMINI_API_KEY") };
        let reading = result.unwrap();
        assert_eq!((reading.windows[0].label.as_str(), reading.windows[0].used), ("week", 1));
        let text = std::fs::read_to_string(&seen).unwrap();
        assert!(
            text.contains(&format!("args=--log-file /dev/null --gemini_dir={} usage --json", folder.display())),
            "{text}"
        );
        assert!(text.contains("key=unset"), "{text}");
        assert!(wait_gone(&pid_file), "the CLI is gone after the lookup");
    }

    #[test]
    fn test_au_the_second_call_inside_five_minutes_is_served_from_the_cache() {
        let home = TempHome::new();
        let work = home.dir.path().join("work");
        let (seen, pid_file) = (work.join("seen"), work.join("pid"));
        std::fs::create_dir_all(&work).unwrap();
        let _fake = FakeAgy::install(&home, &answering(&seen, &pid_file));
        let reader = AgyReader::default();
        let started = Instant::now();
        let first = reader.read_at(&env(&work.join("a")), started).unwrap();
        std::fs::remove_file(&seen).unwrap();
        let again = reader.read_at(&env(&work.join("a")), started + Duration::from_secs(299)).unwrap();
        assert_eq!(again, first);
        assert!(!seen.exists(), "a result inside five minutes is reused without a new CLI");
        reader.read_at(&env(&work.join("a")), started + Duration::from_secs(300)).unwrap();
        assert!(seen.exists(), "after five minutes the CLI is asked again");
    }

    #[test]
    fn test_au_a_lookup_that_times_out_leaves_no_child() {
        let home = TempHome::new();
        let work = home.dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let pid_file = work.join("pid");
        let _fake = FakeAgy::install(&home, &format!("#!/bin/bash\necho $$ > '{}'\nsleep 60\n", pid_file.display()));
        // 제한 시간은 가짜 CLI가 뜰 만큼은 줘야 한다(대화형 로그인 셸이 뜨는 데 시간이 걸린다).
        let reader = AgyReader::with_timing(Duration::from_millis(2000), Duration::from_millis(200));
        let started = Instant::now();
        assert_eq!(reader.read(&env(&work.join("a"))), Err(LookupFailed));
        assert!(started.elapsed() < Duration::from_secs(5), "it did not wait for the sleep");
        assert!(pid_file.exists(), "the fake CLI did start");
        assert!(wait_gone(&pid_file), "an unresponsive lookup is reaped and no child stays");
        assert!(RUNNING.lock().unwrap().is_empty(), "the finished lookup is no longer listed as running");
    }

    #[test]
    fn test_au_a_folder_never_opened_by_the_cli_starts_no_process() {
        let home = TempHome::new();
        let work = home.dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let started = work.join("started");
        let _fake =
            FakeAgy::install(&home, &format!("#!/bin/bash\ntouch '{}'\necho '{}'\n", started.display(), SAMPLE));
        let missing = AgyEnv {
            runtime: Runtime::Native,
            wsl_distribution: None,
            gemini_dir: Some(work.join("never").to_string_lossy().into_owned()),
            data_dir: work.join("never/antigravity-cli").to_string_lossy().into_owned(),
        };
        let reading = AgyReader::default().read(&missing).unwrap();
        assert_eq!(reading, Reading::default());
        assert!(!started.exists(), "no process was started");
        assert!(!work.join("never").exists(), "the lookup did not create the folder");
    }

    #[test]
    fn test_au_concurrent_requests_for_one_folder_share_one_child() {
        let home = TempHome::new();
        let work = home.dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        let (seen, pid_file) = (work.join("seen"), work.join("pid"));
        let _fake = FakeAgy::install(&home, &answering(&seen, &pid_file));
        let reader = Arc::new(AgyReader::default());
        let folder = env(&work.join("a"));
        let handles: Vec<_> = (0..3)
            .map(|_| {
                let (reader, folder) = (reader.clone(), folder.clone());
                std::thread::spawn(move || reader.read(&folder))
            })
            .collect();
        let results: Vec<_> = handles.into_iter().map(|handle| handle.join().unwrap()).collect();
        assert!(results.iter().all(|result| result == &results[0] && result.is_ok()));
        let n_asks = std::fs::read_to_string(&seen).unwrap().lines().filter(|line| line.starts_with("args=")).count();
        assert_eq!(n_asks, 1, "three readers asked the CLI once");
    }

    #[test]
    fn test_au_output_without_a_newline_is_cut_at_the_byte_limit() {
        let home = TempHome::new();
        let work = home.dir.path().join("work");
        std::fs::create_dir_all(&work).unwrap();
        // 줄바꿈 없이 상한(2 KiB)을 크게 넘는 출력을 쏟는다. 시간 제한 전에 상한에서 실패로 끝나야 한다.
        let _fake = FakeAgy::install(&home, "#!/bin/bash\nhead -c 1000000 /dev/zero | tr '\\0' 'x'\nsleep 30\n");
        let reader = AgyReader::with_output_limit(2048);
        let started = Instant::now();
        assert_eq!(reader.read(&env(&work.join("a"))), Err(LookupFailed));
        assert!(started.elapsed() < Duration::from_secs(10), "it did not wait for the 20-second limit");
    }
}
