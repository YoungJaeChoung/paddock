//! `STOP_AGENT`: 터미널에서 도는 에이전트 CLI(Claude·agy) 하나를 검증한 뒤 멈춘다.
//!
//! 계정을 바꾸려고 같은 대화를 다른 계정으로 이어 열 때, 옛 CLI가 먼저 끝나야 같은 대화 파일을 두 CLI가 동시에 쓰지 않는다.
//! 그래서 요청이 가리키는 프로세스(`pid`·시작 시각)가 지금 이 터미널의 앞쪽 에이전트와 같을 때만 SIGTERM을 보내고, 셸이나 다른 프로그램은 건드리지 않는다.
//! agy는 한 프로세스 안에서 대화를 바꿀 수 있어, 요청이 대화(`session_id`)를 함께 가리키면 지금 읽은 대화도 같아야 한다.
//! 끝나기를 150 ms마다 다시 읽어 확인하고, 10초 안에 안 끝나면 강제로 죽이지 않고 문장으로 알린다.
//! Windows 네이티브 터미널은 CLI를 안전하게 멈출 방법이 없어 거부한다(사용자가 Ctrl+C로 끝낸다).
use std::time::{Duration, Instant};

use paddock_core::account_session::SessionIdentity;
use paddock_core::agent_model::{is_shell, program_name};
use paddock_core::agy_conversation::parse_presence_lock;
use paddock_protocol::message::{StopAgent, StopAgentReply};

use crate::probe::Reading;

/// 끝나기를 기다리는 최대 시간.
pub const STOP_TIMEOUT: Duration = Duration::from_secs(10);
/// 끝났는지 다시 읽는 간격.
pub const STOP_POLL: Duration = Duration::from_millis(150);

pub const CHANGED: &str = "The conversation changed. Open the account menu again.";
pub const NOT_IN_TIME: &str = "Claude did not stop in time. Exit it in the terminal before switching accounts.";
#[cfg(windows)]
pub const WINDOWS_NATIVE: &str =
    "Exit Claude with Ctrl+C first, then switch accounts. Windows cannot safely stop this CLI automatically.";
pub const NOT_STOPPED: &str = "Claude could not be stopped. Exit it in the terminal before switching accounts.";
pub const UNREADABLE: &str = "Claude could not be checked. Try again.";

/// 위 문장들은 Claude 기준이다. 다른 도구(`tool`는 화면에 보이는 이름)에는 도구 이름만 바꿔 쓴다.
///
/// Examples
/// --------
/// | 문장                      | tool          | 결과                                          |
/// |---------------------------|---------------|-----------------------------------------------|
/// | `NOT_IN_TIME`             | `Claude`      | `NOT_IN_TIME` 그대로                          |
/// | `NOT_IN_TIME`             | `Antigravity` | `Antigravity did not stop in time. …`         |
/// | `CHANGED`(도구 이름 없음) | `Antigravity` | `CHANGED` 그대로                              |
pub fn named(
    sentence: &str,
    tool: &str,
) -> String {
    sentence.replacen("Claude", tool, 1)
}

/// 터미널 앞쪽 에이전트 프로세스의 정체: 번호와 시작 표지(`Reading.start_mark`), agy는 지금 열고 있는 대화.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    pub pid: u32,
    pub start_mark: Option<u64>,
    /// 지금 읽은 대화(agy만). 읽지 못했거나 Claude이면 None이다.
    pub session_id: Option<String>,
}

/// 지금 읽은 터미널 앞쪽의 모양. "에이전트가 없다"를 세 가지로 나눠 둔다: 끝났다고 믿어도 되는 것은 `Gone`뿐이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Front {
    /// 에이전트(claude·agy)가 앞쪽에 있다.
    Agent(Identity),
    /// 앞쪽이 셸 자신이다. 에이전트가 끝났다.
    Gone,
    /// 셸도 에이전트도 아닌 다른 명령이 앞쪽에 있다.
    Other,
    /// 앞쪽을 읽지 못했다(조사 실패·시간 초과).
    Unreadable,
}

/// 조사 결과(없으면 읽지 못한 것)를 앞쪽의 모양으로 가른다.
///
/// Examples
/// --------
/// | 조사 결과                       | 결과          |
/// |---------------------------------|---------------|
/// | 앞쪽 `claude`, pid 있음         | `Agent`       |
/// | 앞쪽 `agy`, pid 있음(잠금 읽음) | `Agent`(그 대화) |
/// | 앞쪽 `bash`                     | `Gone`        |
/// | 앞쪽 `sleep`                    | `Other`       |
/// | 앞쪽 `claude`인데 pid를 모름    | `Unreadable`  |
/// | 읽지 못함                       | `Unreadable`  |
pub fn front_of(reading: Option<&Reading>) -> Front {
    let mut front = Front::Unreadable;
    if let Some(reading) = reading {
        let program = program_name(&reading.argv);
        if program.as_deref().is_some_and(|name| SessionIdentity::AGENTS.contains(&name)) {
            if let Some(pid) = reading.pid {
                let session_id =
                    reading.presence_lock.as_deref().and_then(parse_presence_lock).map(|presence| presence.session_id);
                front = Front::Agent(Identity { pid, start_mark: reading.start_mark, session_id });
            }
        } else if is_shell(program.as_deref()) {
            front = Front::Gone;
        } else if program.is_some() {
            front = Front::Other;
        }
    }
    front
}

impl Identity {
    /// 요청이 가리키는 프로세스와 같은지(pid와 시작 표지). 시작 표지를 둘 다 알 때만 비교한다.
    /// 신호를 보낸 뒤 "아직 살아 있는가"는 이것만으로 판정한다: agy가 잠금을 먼저 풀어 대화가 읽히지 않아도 프로세스가 남아 있으면 안 멈춘 것이다.
    fn same_process(
        &self,
        request: &StopAgent,
    ) -> bool {
        self.pid == request.pid
            && match (self.start_mark, request.start_mark) {
                (Some(now), Some(asked)) => now == asked,
                _ => true,
            }
    }

    /// 신호를 보내기 전 검사: 같은 프로세스이고, 요청이 대화를 가리키면 지금 읽은 대화가 그것과 같아야 한다(읽지 못했으면 같다고 하지 않는다).
    fn matches(
        &self,
        request: &StopAgent,
    ) -> bool {
        self.same_process(request)
            && match (&request.session_id, &self.session_id) {
                (Some(asked), Some(now)) => now == asked,
                (Some(_), None) => false,
                (None, _) => true,
            }
    }
}

/// 요청을 검증하고 에이전트에 종료 신호를 보낸 뒤 끝나기를 기다린다.
///
/// `read`는 이 터미널 앞쪽을 지금 다시 읽는다. `signal`은 종료 신호를 보내고 실패하면 이유 문장을 돌려준다.
/// `tool`은 문장에 쓸 도구의 화면 이름이다(`Claude`·`Antigravity`).
/// 앞쪽을 읽지 못한 것(`Unreadable`)을 "끝났다"로 믿으면 안 된다: 호출자가 옛 터미널을 끝내고 새 터미널을 여는 근거가 되기 때문이다.
///
/// Examples
/// --------
/// | 지금 읽은 앞쪽                | 결과                                              |
/// |-------------------------------|---------------------------------------------------|
/// | 요청과 같은 프로세스          | 신호를 보내고 끝나면 `stopped: true`              |
/// | 다른 pid·다른 시작 표지       | 신호 없이 `The conversation changed…`             |
/// | 같은 프로세스·다른 대화(agy)  | 신호 없이 `The conversation changed…`             |
/// | 셸 자신(`Gone`)               | 신호 없이 `stopped: true`(이미 끝났다)            |
/// | 다른 명령(`Other`)            | 신호 없이 `Finish the other command…`             |
/// | 읽지 못함(`Unreadable`)       | 신호 없이 `Claude could not be checked…`          |
/// | 신호 뒤 10초 넘게 남음        | `Claude did not stop in time…`                    |
/// | 신호 뒤 같은 프로세스가 대화 없이 남음(agy가 잠금만 풀음) | `…did not stop in time…`(멈췄다고 답하지 않는다) |
pub fn stop_agent(
    request: &StopAgent,
    read: &dyn Fn() -> Front,
    signal: &dyn Fn(u32) -> Result<(), String>,
    timeout: Duration,
    poll: Duration,
    tool: &str,
) -> StopAgentReply {
    let reply = |stopped: bool, message: &str| StopAgentReply { id: request.id, stopped, message: message.to_string() };
    match read() {
        // 이미 끝났다. 할 일이 없다.
        Front::Gone => reply(true, ""),
        Front::Other => reply(false, SessionIdentity::BUSY),
        Front::Unreadable => reply(false, &named(UNREADABLE, tool)),
        Front::Agent(current) if !current.matches(request) => reply(false, CHANGED),
        Front::Agent(_) => match signal(request.pid) {
            Err(message) => reply(false, &message),
            Ok(()) => {
                let end = Instant::now() + timeout;
                let mut running = true;
                while running && Instant::now() < end {
                    std::thread::sleep(poll);
                    // 읽지 못한 동안은 끝났는지 모르므로 계속 기다린다.
                    running = match read() {
                        Front::Agent(current) => current.same_process(request),
                        Front::Unreadable => true,
                        Front::Gone | Front::Other => false,
                    };
                }
                if running { reply(false, &named(NOT_IN_TIME, tool)) } else { reply(true, "") }
            }
        },
    }
}

/// 이 컴퓨터(Linux·macOS)의 프로세스에 SIGTERM을 보낸다.
#[cfg(unix)]
pub fn terminate(pid: u32) -> Result<(), String> {
    let result = unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    if result == 0 { Ok(()) } else { Err(NOT_STOPPED.to_string()) }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    fn request() -> StopAgent {
        StopAgent { id: 3, pid: 40, start_mark: Some(900), session_id: None }
    }

    fn fast(
        read: &dyn Fn() -> Front,
        signal: &dyn Fn(u32) -> Result<(), String>,
    ) -> StopAgentReply {
        stop_agent(&request(), read, signal, Duration::from_millis(300), Duration::from_millis(10), "Claude")
    }

    #[test]
    fn test_c_d77_stop_agent_signals_only_the_verified_pid_and_refuses_a_changed_process() {
        let signalled = Cell::new(None);
        let same = || Front::Agent(Identity { pid: 40, start_mark: Some(900), session_id: None });
        let gone_after_signal = || if signalled.get().is_some() { Front::Gone } else { same() };
        let reply = fast(&gone_after_signal, &|pid| {
            signalled.set(Some(pid));
            Ok(())
        });
        assert_eq!((reply.stopped, reply.message.as_str(), signalled.get()), (true, "", Some(40)));
        for changed in [
            Front::Agent(Identity { pid: 41, start_mark: Some(900), session_id: None }),
            Front::Agent(Identity { pid: 40, start_mark: Some(901), session_id: None }),
        ] {
            let sent = Cell::new(false);
            let reply = fast(&|| changed.clone(), &|_| {
                sent.set(true);
                Ok(())
            });
            assert_eq!((reply.stopped, reply.message.as_str(), sent.get()), (false, CHANGED, false), "{changed:?}");
        }
    }

    #[test]
    fn test_c_d77_an_agent_that_is_already_gone_is_stopped_without_a_signal_and_a_stubborn_one_is_reported_not_killed()
    {
        let sent = Cell::new(false);
        let reply = fast(&|| Front::Gone, &|_| {
            sent.set(true);
            Ok(())
        });
        assert!(reply.stopped && !sent.get());
        let stubborn =
            fast(&|| Front::Agent(Identity { pid: 40, start_mark: Some(900), session_id: None }), &|_| Ok(()));
        assert_eq!((stubborn.stopped, stubborn.message.as_str()), (false, NOT_IN_TIME));
        let refused =
            fast(
                &|| Front::Agent(Identity { pid: 40, start_mark: None, session_id: None }),
                &|_| Err("no".to_string()),
            );
        assert_eq!((refused.stopped, refused.message.as_str()), (false, "no"));
    }

    #[test]
    fn test_c_d77_a_probe_that_failed_is_not_taken_as_the_agent_having_ended() {
        // WSL 조사가 시간 초과로 실패한 흉내: 읽지 못한 터미널은 "끝났다"가 아니다.
        let sent = Cell::new(false);
        let reply = fast(&|| front_of(None), &|_| {
            sent.set(true);
            Ok(())
        });
        assert_eq!((reply.stopped, reply.message.as_str(), sent.get()), (false, UNREADABLE, false));
        // 신호를 보낸 뒤 읽기가 계속 실패하면 끝났는지 모르므로 시간 안에 끝났다고 하지 않는다.
        let signalled = Cell::new(false);
        let gone_then_blind = || {
            if signalled.get() {
                Front::Unreadable
            } else {
                Front::Agent(Identity { pid: 40, start_mark: Some(900), session_id: None })
            }
        };
        let reply = fast(&gone_then_blind, &|_| {
            signalled.set(true);
            Ok(())
        });
        assert_eq!((reply.stopped, reply.message.as_str()), (false, NOT_IN_TIME));
    }

    #[test]
    fn test_c_d77_another_command_that_took_the_front_after_claude_ended_is_refused_without_a_signal() {
        let sent = Cell::new(false);
        let program = Reading {
            cwd: None,
            argv: vec!["sleep".to_string(), "30".to_string()],
            env: None,
            runtime: paddock_core::agent_account::Runtime::Native,
            distribution: String::new(),
            pid: Some(77),
            started_at: None,
            start_mark: Some(1),
            session_record: None,
            presence_lock: None,
        };
        let front = front_of(Some(&program));
        assert_eq!(front, Front::Other);
        let reply = fast(&|| front.clone(), &|_| {
            sent.set(true);
            Ok(())
        });
        assert_eq!((reply.stopped, reply.message.as_str(), sent.get()), (false, SessionIdentity::BUSY, false));
    }

    #[test]
    fn test_c_d77_the_front_is_sorted_into_agent_shell_other_and_unreadable() {
        let reading = |argv: &[&str], pid: Option<u32>| Reading {
            cwd: None,
            argv: argv.iter().map(|arg| arg.to_string()).collect(),
            env: None,
            runtime: paddock_core::agent_account::Runtime::Native,
            distribution: String::new(),
            pid,
            started_at: None,
            start_mark: Some(5),
            session_record: None,
            presence_lock: None,
        };
        assert_eq!(
            front_of(Some(&reading(&["claude"], Some(9)))),
            Front::Agent(Identity { pid: 9, start_mark: Some(5), session_id: None })
        );
        assert_eq!(front_of(Some(&reading(&["-bash"], Some(9)))), Front::Gone);
        assert_eq!(front_of(Some(&reading(&["sleep", "30"], Some(9)))), Front::Other);
        assert_eq!(front_of(Some(&reading(&["claude"], None))), Front::Unreadable);
        assert_eq!(front_of(Some(&reading(&[], Some(9)))), Front::Unreadable);
        assert_eq!(front_of(None), Front::Unreadable);
    }

    #[cfg(unix)]
    #[test]
    fn test_c_d77_terminate_sends_sigterm_to_a_fake_claude_that_traps_it_and_leaves_its_parent_shell_alone() {
        use std::io::{BufRead, BufReader};
        use std::process::{Command, Stdio};
        // 가짜 claude: TERM을 받으면 BYE를 찍고 끝나는 셸 스크립트.
        let mut fake = Command::new("sh")
            .args(["-c", "trap 'echo BYE; exit 0' TERM; echo READY; while :; do sleep 0.1; done"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(fake.stdout.take().unwrap()).lines();
        assert_eq!(lines.next().unwrap().unwrap(), "READY");
        terminate(fake.id()).unwrap();
        assert_eq!(lines.next().unwrap().unwrap(), "BYE");
        assert!(fake.wait().unwrap().success());
    }

    fn agy_front(session: Option<&str>) -> Front {
        Front::Agent(Identity { pid: 40, start_mark: Some(900), session_id: session.map(str::to_string) })
    }

    #[test]
    fn test_c_agy_4_an_agy_front_is_an_agent_with_the_conversation_it_holds_and_claude_has_none() {
        let reading = |argv: &[&str], lock: Option<&str>| Reading {
            cwd: None,
            argv: argv.iter().map(|arg| arg.to_string()).collect(),
            env: None,
            runtime: paddock_core::agent_account::Runtime::Native,
            distribution: String::new(),
            pid: Some(40),
            started_at: None,
            start_mark: Some(900),
            session_record: None,
            presence_lock: lock.map(str::to_string),
        };
        let lock = "/home/me/.gemini/antigravity-cli/presence/0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10.lock";
        assert_eq!(
            front_of(Some(&reading(&["agy"], Some(lock)))),
            agy_front(Some("0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10"))
        );
        // 잠금을 못 읽은 agy도 에이전트이지만 대화는 모른다.
        assert_eq!(front_of(Some(&reading(&["/usr/local/bin/agy", "--gemini_dir=/a"], None))), agy_front(None));
        assert_eq!(
            front_of(Some(&reading(&["claude"], Some(lock)))),
            agy_front(Some("0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10"))
        );
    }

    #[test]
    fn test_c_agy_4_a_stop_request_with_a_conversation_signals_only_while_the_same_conversation_is_held() {
        let id = "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10";
        let asked = StopAgent { session_id: Some(id.to_string()), ..request() };
        let run = |front: Front| {
            let sent = Cell::new(false);
            let reply = stop_agent(
                &asked,
                &|| front.clone(),
                &|_| {
                    sent.set(true);
                    Ok(())
                },
                Duration::from_millis(100),
                Duration::from_millis(10),
                "Antigravity",
            );
            (reply.stopped, reply.message, sent.get())
        };
        // 다른 대화·읽지 못한 대화는 같은 프로세스여도 신호 없이 거부한다.
        for front in [agy_front(Some("0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a11")), agy_front(None)] {
            assert_eq!(run(front.clone()), (false, CHANGED.to_string(), false), "{front:?}");
        }
        // 같은 대화면 신호를 보내고, 끝나지 않으면 도구 이름을 바꾼 문장으로 알린다.
        let (stopped, message, sent) = run(agy_front(Some(id)));
        assert_eq!((stopped, sent), (false, true));
        assert_eq!(message, "Antigravity did not stop in time. Exit it in the terminal before switching accounts.");
        // 대화를 가리키지 않는 요청(Claude)은 대화를 비교하지 않는다.
        assert!(request().session_id.is_none());
        let unchecked = stop_agent(
            &request(),
            &|| Front::Gone,
            &|_| Ok(()),
            Duration::from_millis(100),
            Duration::from_millis(10),
            "Claude",
        );
        assert!(unchecked.stopped);
    }

    #[test]
    fn test_c_agy_4_an_agy_that_released_its_lock_but_is_still_running_is_not_reported_as_stopped() {
        let id = "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10";
        let asked = StopAgent { session_id: Some(id.to_string()), ..request() };
        let signalled = Cell::new(false);
        // 신호 뒤 같은 프로세스가 잠금(대화)만 풀고 남아 있다. 대화를 읽지 못해도 프로세스가 살아 있으면 멈춘 것이 아니다.
        let read = || if signalled.get() { agy_front(None) } else { agy_front(Some(id)) };
        let reply = stop_agent(
            &asked,
            &read,
            &|_| {
                signalled.set(true);
                Ok(())
            },
            Duration::from_millis(100),
            Duration::from_millis(10),
            "Antigravity",
        );
        assert_eq!((reply.stopped, signalled.get()), (false, true));
        assert!(reply.message.starts_with("Antigravity did not stop in time"), "{}", reply.message);
        // 같은 프로세스가 다른 대화로 옮겨 남아 있어도 마찬가지다.
        let moved = || agy_front(Some("0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a11"));
        let signalled_again = Cell::new(false);
        let read_again = || if signalled_again.get() { moved() } else { agy_front(Some(id)) };
        let reply = stop_agent(
            &asked,
            &read_again,
            &|_| {
                signalled_again.set(true);
                Ok(())
            },
            Duration::from_millis(100),
            Duration::from_millis(10),
            "Antigravity",
        );
        assert!(!reply.stopped, "{reply:?}");
    }

    #[test]
    fn test_c_agy_4_the_sentences_name_the_tool_and_claudes_stay_as_they_were() {
        assert_eq!(named(NOT_IN_TIME, "Claude"), NOT_IN_TIME);
        assert_eq!(named(UNREADABLE, "Antigravity"), "Antigravity could not be checked. Try again.");
        assert_eq!(
            named(NOT_STOPPED, "Antigravity"),
            "Antigravity could not be stopped. Exit it in the terminal before switching accounts."
        );
        assert_eq!(named(CHANGED, "Antigravity"), CHANGED);
    }
}
