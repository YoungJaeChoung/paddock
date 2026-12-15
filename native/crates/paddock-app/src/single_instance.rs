//! 앱 중복 실행 방지(Windows): 같은 사용자 폴더(`~/.paddock/native`)에서 이미 앱이 떠 있으면 새 프로세스는 창을 만들거나 데몬에 붙기 전에
//! 기존 앱의 주 창을 앞으로 가져오고 끝낸다.
//!
//! 앱이 둘 뜨면 나중 앱이 데몬의 터미널 연결을 모두 가져가 먼저 앱의 터미널이 끊기고, 두 앱이 `state.json`도 서로 덮어쓴다.
//! 실행 중 판정은 `app.lock`(데몬·원격 게이트웨이와 같은 파일 잠금)으로 한다 — 프로세스가 죽으면 운영체제가 잠금을 풀어 낡은 잠금이 남지 않는다.
//! 주 창은 잠금을 쥔 앱이 `app.window`에 적어 둔 `pid`와 창 핸들로 찾고, 그 창이 정말 그 pid의 것인지 확인한 뒤 앞으로 가져온다.
//! 분리 창은 적지 않으므로 대상이 아니다. 다른 가상 데스크톱의 창도 대상이다.
use std::io;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use paddock_protocol::daemon_info::native_dir;
use paddock_protocol::daemon_lock::DaemonLock;

use crate::app_log;

/// 앱 단일 실행 잠금 파일 이름.
const LOCK_FILE: &str = "app.lock";
/// 잠금을 쥔 앱의 pid와 주 창 핸들을 적는 파일 이름.
const WINDOW_FILE: &str = "app.window";

/// 기존 앱이 끝나는 중이거나 아직 창을 만들기 전일 때 기다리는 한도와 확인 간격.
struct Patience {
    timeout: Duration,
    interval: Duration,
}

/// 설치 프로그램의 교체 후 재실행이나 막 시작한 앱의 창 생성을 기다릴 만큼, 그러나 앱이 안 열리는 것으로 느껴지지 않을 만큼.
const PATIENCE: Patience = Patience { timeout: Duration::from_secs(4), interval: Duration::from_millis(100) };

/// 중복 실행 확인이 끝난 뒤 이 프로세스가 할 일.
pub enum Entry {
    /// 창을 열어 평소처럼 일한다. `Guard`를 앱이 끝날 때까지 쥔다.
    Open(Guard),
    /// 기존 앱의 창을 앞으로 가져왔다. 아무것도 열지 않고 끝낸다.
    Handed,
}

/// 쥐고 있는 동안 다른 앱이 뜨지 못하게 하는 값. 잠금을 얻지 못한 채 여는 경우(확인 실패)에는 잠금이 없다.
pub struct Guard {
    lock: Option<DaemonLock>,
}

impl Guard {
    /// 이 프로세스가 앱 단일 실행 잠금을 쥐고 있는가. 쥔 쪽만 주 창을 `app.window`에 적는다.
    pub fn holds_lock(&self) -> bool {
        self.lock.is_some()
    }
}

/// 기존 앱이 있는지 확인하고, 있으면 그 주 창을 앞으로 가져온다.
///
/// 앱이 이미 떠 있는데 또 실행됐을 때 창이 둘 생기는 것을 막기 위해 앱 시작 맨 앞에서 부른다.
/// `skip`이면(자동 점검 실행: 사용자의 창을 건드리면 안 된다) 확인 없이 `Open`이다.
/// 잠금 파일을 다루지 못하거나 시간 안에 잠금도 창도 얻지 못하면, 앱이 안 열리는 것보다 낫도록 기록만 남기고 `Open`이다.
/// Windows가 아니면 아무것도 확인하지 않고 `Open`이다.
///
/// Examples
/// --------
/// | 상태                                  | 결과                         |
/// |---------------------------------------|------------------------------|
/// | 잠금을 쥔 앱이 없음                   | `Open`(잠금 쥠)              |
/// | 다른 앱이 쥐고 있고 주 창이 보임      | 창을 앞으로 가져온 뒤 `Handed` |
/// | 잠금 파일 오류, 시간 초과             | `Open`(잠금 없음)            |
/// | `skip` 또는 Windows가 아님            | `Open`(잠금 없음)            |
pub fn enter(skip: bool) -> Entry {
    if skip || !cfg!(windows) {
        Entry::Open(Guard { lock: None })
    } else {
        match negotiate(|| DaemonLock::try_acquire_named(LOCK_FILE), find_main_window, &PATIENCE) {
            Claim::Owner(lock) => {
                // 앞서 죽은 앱이 남긴 창 핸들이 그대로 남아 있지 않게 pid만 적어 둔다. 창 핸들은 창을 만든 뒤 `record_main_window`가 적는다.
                if let Err(error) = write_record(&Record { pid: std::process::id(), hwnd: None }) {
                    app_log::event(&format!("single instance: could not write {WINDOW_FILE}: {error}"));
                }
                Entry::Open(Guard { lock: Some(lock) })
            }
            Claim::Running { pid, hwnd } => {
                let shown = raise_window(hwnd);
                app_log::event(&format!(
                    "already running (pid {pid}); brought the existing window to the front{}",
                    if shown { "" } else { " (the system refused to make it the foreground window)" }
                ));
                Entry::Handed
            }
            Claim::Unverified(reason) => {
                app_log::event(&format!("single instance check skipped, opening normally: {reason}"));
                Entry::Open(Guard { lock: None })
            }
        }
    }
}

/// 주 창을 `app.window`에 적는다. 다른 실행이 이 창을 찾아 앞으로 가져올 수 있게 창을 만든 직후 잠금을 쥔 앱이 부른다.
///
/// 파일을 쓰지 못해도 앱은 계속 일하므로 기록만 남긴다.
pub fn record_main_window(hwnd: isize) {
    if let Err(error) = write_record(&Record { pid: std::process::id(), hwnd: Some(hwnd) }) {
        app_log::event(&format!("single instance: could not write {WINDOW_FILE}: {error}"));
    }
}

/// `app.window`에 적는 내용: 잠금을 쥔 앱의 pid와, 창을 만든 뒤에는 그 주 창의 핸들.
#[derive(Debug, PartialEq, Eq)]
struct Record {
    pid: u32,
    hwnd: Option<isize>,
}

impl Record {
    /// 파일 내용: `<pid>` 또는 `<pid> <hwnd>`.
    fn to_text(&self) -> String {
        match self.hwnd {
            Some(hwnd) => format!("{} {hwnd}", self.pid),
            None => self.pid.to_string(),
        }
    }

    /// 파일 내용을 읽는다. 비었거나 쓰는 도중이어서 읽을 수 없으면 `None`이다.
    ///
    /// Examples
    /// --------
    /// | 내용        | 결과                          |
    /// |-------------|-------------------------------|
    /// | `12`        | pid 12, 창 핸들 없음          |
    /// | `12 4660`   | pid 12, 창 핸들 4660          |
    /// | `12 x`, 빈 칸 | `None`                      |
    fn parse(text: &str) -> Option<Record> {
        let mut parts = text.split_whitespace();
        let pid = parts.next()?.parse().ok()?;
        let hwnd = match parts.next() {
            Some(text) => Some(text.parse().ok()?),
            None => None,
        };
        parts.next().is_none().then_some(Record { pid, hwnd })
    }
}

fn record_path() -> PathBuf {
    native_dir().join(WINDOW_FILE)
}

fn write_record(record: &Record) -> io::Result<()> {
    std::fs::write(record_path(), record.to_text())
}

fn read_record() -> Option<Record> {
    std::fs::read_to_string(record_path()).ok().and_then(|text| Record::parse(&text))
}

/// 잠금과 기존 창을 기다린 결과.
enum Claim {
    /// 잠금을 얻었다. 이 프로세스가 앱이다.
    Owner(DaemonLock),
    /// 다른 앱이 잠금을 쥐고 있고 그 앱의 주 창을 찾았다.
    Running { pid: u32, hwnd: isize },
    /// 잠금 파일 오류나 시간 초과로 둘 다 얻지 못했다. 이유 문장을 담는다.
    Unverified(String),
}

/// 잠금 얻기와 기존 주 창 찾기를 `patience` 안에서 번갈아 시도해 먼저 되는 쪽을 돌려준다.
///
/// 기존 앱이 막 끝나는 중이면 곧 잠금이 풀리고, 막 시작한 중이면 곧 창이 생기므로 짧게 기다린다.
/// 잠금 파일의 입출력 오류는 기다려도 풀리지 않으므로 바로 `Unverified`다.
fn negotiate(
    mut try_lock: impl FnMut() -> io::Result<Option<DaemonLock>>,
    mut find_window: impl FnMut() -> Option<(u32, isize)>,
    patience: &Patience,
) -> Claim {
    let deadline = Instant::now() + patience.timeout;
    loop {
        let claim = match try_lock() {
            Ok(Some(lock)) => Some(Claim::Owner(lock)),
            Ok(None) => find_window().map(|(pid, hwnd)| Claim::Running { pid, hwnd }),
            Err(error) => Some(Claim::Unverified(format!("lock file error: {error}"))),
        };
        if let Some(claim) = claim {
            break claim;
        }
        if Instant::now() >= deadline {
            break Claim::Unverified(format!(
                "neither the lock nor the existing window was available within {:?}",
                patience.timeout
            ));
        }
        std::thread::sleep(patience.interval);
    }
}

/// 잠금을 쥔 앱이 적어 둔 주 창을 찾는다. 창 핸들이 아직 안 적혔거나 그 pid의 보이는 창이 아니면 `None`이다.
fn find_main_window() -> Option<(u32, isize)> {
    read_record().and_then(|record| {
        let hwnd = record.hwnd?;
        window_is_visible_of(hwnd, record.pid).then_some((record.pid, hwnd))
    })
}

/// `hwnd`가 `pid` 프로세스가 만든, 보이는 창인가. 다른 가상 데스크톱의 창(DWM이 가린 창)도 보이는 창이다.
#[cfg(windows)]
fn window_is_visible_of(
    hwnd: isize,
    pid: u32,
) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsWindow, IsWindowVisible};

    let handle = hwnd as *mut std::ffi::c_void;
    let mut owner_pid = 0u32;
    // SAFETY: 핸들 값은 검사용으로만 넘기고(없는 창이면 0을 돌려준다), 출력 인자는 이 함수의 지역 변수다.
    unsafe {
        IsWindow(handle) != 0 && IsWindowVisible(handle) != 0 && {
            GetWindowThreadProcessId(handle, &mut owner_pid);
            owner_pid == pid
        }
    }
}

#[cfg(not(windows))]
fn window_is_visible_of(
    _hwnd: isize,
    _pid: u32,
) -> bool {
    false
}

/// 창을 앞으로 가져온다. 최소화돼 있을 때만 복원해 최대화 상태는 그대로 둔다. 시스템이 앞으로 가져오기를 허용했으면 `true`다.
///
/// 새로 실행된 프로세스가 직접 불러야 전경 권한이 있다 — 사용자가 방금 실행해 이 프로세스가 전경 권한을 받는다.
#[cfg(windows)]
fn raise_window(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_RESTORE, SetForegroundWindow, ShowWindow};

    let handle = hwnd as *mut std::ffi::c_void;
    // SAFETY: 핸들 값만 넘기고, 이미 사라진 창이면 호출이 실패한 값을 돌려줄 뿐이다.
    unsafe {
        if IsIconic(handle) != 0 {
            ShowWindow(handle, SW_RESTORE);
        }
        SetForegroundWindow(handle) != 0
    }
}

#[cfg(not(windows))]
fn raise_window(_hwnd: isize) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::test_support::TempHome;

    const QUICK: Patience = Patience { timeout: Duration::from_millis(150), interval: Duration::from_millis(5) };

    fn free_lock() -> io::Result<Option<DaemonLock>> {
        Ok(Some(DaemonLock::try_acquire_named("negotiate-test.lock")?.expect("test lock is free")))
    }

    #[test]
    fn test_record_round_trips_and_rejects_garbage() {
        assert_eq!(Record::parse(&Record { pid: 12, hwnd: None }.to_text()), Some(Record { pid: 12, hwnd: None }));
        assert_eq!(
            Record::parse(&Record { pid: 12, hwnd: Some(4660) }.to_text()),
            Some(Record { pid: 12, hwnd: Some(4660) })
        );
        assert_eq!(Record::parse("12 x"), None);
        assert_eq!(Record::parse(""), None);
        assert_eq!(Record::parse("12 5 6"), None);
    }

    #[test]
    fn test_free_lock_makes_this_process_the_owner_without_looking_for_a_window() {
        let _home = TempHome::new();
        let looked = Cell::new(false);
        let claim = negotiate(
            free_lock,
            || {
                looked.set(true);
                None
            },
            &QUICK,
        );
        assert!(matches!(claim, Claim::Owner(_)));
        assert!(!looked.get());
    }

    #[test]
    fn test_busy_lock_with_a_visible_window_hands_over_to_it() {
        let claim = negotiate(|| Ok(None), || Some((7, 99)), &QUICK);
        assert!(matches!(claim, Claim::Running { pid: 7, hwnd: 99 }));
    }

    #[test]
    fn test_window_appearing_while_waiting_is_found() {
        let n_tries = Cell::new(0);
        let claim = negotiate(
            || Ok(None),
            || {
                n_tries.set(n_tries.get() + 1);
                (n_tries.get() >= 3).then_some((7, 99))
            },
            &QUICK,
        );
        assert!(matches!(claim, Claim::Running { .. }));
        assert_eq!(n_tries.get(), 3);
    }

    #[test]
    fn test_lock_released_while_waiting_makes_this_process_the_owner() {
        let _home = TempHome::new();
        let n_tries = Cell::new(0);
        let claim = negotiate(
            || {
                n_tries.set(n_tries.get() + 1);
                if n_tries.get() >= 3 { free_lock() } else { Ok(None) }
            },
            || None,
            &QUICK,
        );
        assert!(matches!(claim, Claim::Owner(_)));
    }

    #[test]
    fn test_nothing_available_gives_up_after_the_timeout() {
        let started = Instant::now();
        let claim = negotiate(|| Ok(None), || None, &QUICK);
        assert!(matches!(claim, Claim::Unverified(_)));
        assert!(started.elapsed() >= QUICK.timeout);
    }

    #[test]
    fn test_lock_file_error_gives_up_at_once() {
        let started = Instant::now();
        let claim = negotiate(|| Err(io::Error::other("disk gone")), || Some((7, 99)), &QUICK);
        assert!(matches!(claim, Claim::Unverified(reason) if reason.contains("disk gone")));
        assert!(started.elapsed() < QUICK.timeout);
    }

    #[test]
    fn test_app_lock_is_exclusive_and_independent_of_the_daemon_lock() {
        let _home = TempHome::new();
        let daemon = DaemonLock::try_acquire().unwrap();
        let first = negotiate(|| DaemonLock::try_acquire_named(LOCK_FILE), || None, &QUICK);
        assert!(daemon.is_some() && matches!(first, Claim::Owner(_)));
        let second = negotiate(|| DaemonLock::try_acquire_named(LOCK_FILE), || None, &QUICK);
        assert!(matches!(second, Claim::Unverified(_)), "a second app must not get the lock");
    }

    #[test]
    fn test_entry_is_open_without_a_lock_when_skipped() {
        assert!(matches!(enter(true), Entry::Open(guard) if !guard.holds_lock()));
    }
}
