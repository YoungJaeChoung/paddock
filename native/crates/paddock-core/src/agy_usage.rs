//! Antigravity CLI(`agy`)에게 계정 한도를 묻는 규칙: 어떤 프로그램을 어떤 인자·환경으로 띄울지, 출력 JSON에서 창 읽기.
//!
//! `agy --log-file /dev/null usage --json`은 한 줄 JSON 하나를 찍고 끝난다(대화·모델 요청 없음). 로그 파일을 따로 두지 않아
//! 조회마다 로그 폴더에 파일이 늘지 않는다. 계정 폴더는 `--gemini_dir` 루트 인자로 알린다(하위 명령 뒤에 두면 거부된다).
//! 프로세스 실행과 시간 제한은 호출자(앱의 작업 스레드)가 맡는다.
use std::time::Duration;

use chrono::DateTime;
use serde_json::Value;

use crate::account_launch::AUTH_ENV;
use crate::agent_account::Runtime;
use crate::codex_usage::{Invocation, LookupFailed};
use crate::cwd_report::encode_powershell;
use crate::usage_model::{Reading, Reset, UsageWindow, window_order};

/// 실시간 조회의 한도.
pub struct AgyUsage;

impl AgyUsage {
    /// 성공한 읽기를 계정 폴더마다 다시 쓰는 시간(초). 5시간 한도도 빠르게 줄 수 있어 상태 줄 주기(120초)와 맞춘다.
    pub const CACHE_SECONDS: u64 = 120;
    /// 조회 하나가 끝나기를 기다리는 최대 시간.
    pub const TIMEOUT: Duration = Duration::from_secs(20);
    /// 답을 받은 뒤 CLI가 스스로 끝나기를 기다리는 시간. 이 안에 안 끝나면 이 조회가 만든 프로세스만 강제로 끝낸다.
    pub const CLEANUP: Duration = Duration::from_secs(1);
    /// 표준 출력이 이 크기를 넘으면 조회를 실패로 끝낸다.
    pub const N_OUTPUT_BYTES: usize = 1024 * 1024;
    pub const UNAVAILABLE: &'static str =
        "Antigravity usage could not be read. Open this account in Antigravity, sign in if needed, and try again.";
}

/// 한도를 물을 Antigravity 계정 폴더 하나와 그 환경.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyEnv {
    pub runtime: Runtime,
    /// WSL이면 배포판 이름(비면 기본 배포판).
    pub wsl_distribution: Option<String>,
    /// 실행 환경 안에서 보인 계정 폴더(`--gemini_dir`로 넘길 값). WSL이면 Linux 경로다. None이면 CLI의 기본 폴더(`~/.gemini`)다.
    pub gemini_dir: Option<String>,
    /// 이 앱이 볼 수 있는 계정 폴더 안의 `antigravity-cli` 폴더(WSL은 `\\wsl.localhost\…` 경로). 없으면 그 폴더로 CLI를 연 적이 없다.
    pub data_dir: String,
}

impl AgyEnv {
    /// 읽기 캐시의 키: 실행 환경·배포판·계정 폴더.
    pub fn cache_key(&self) -> String {
        format!(
            "{}|{}|{}",
            if self.runtime == Runtime::Wsl { "wsl" } else { "native" },
            self.wsl_distribution.as_deref().unwrap_or(""),
            self.gemini_dir.as_deref().unwrap_or("")
        )
    }
}

/// 저장한 환경(계정 폴더)에서 `agy usage --json`을 띄우는 명령. 셸 초기화 뒤의 환경을 쓰되, 계정 경로를 셸 글자에 끼우지 않는다.
///
/// WSL은 `wsl.exe`가 Linux 자식에게 신호를 안정적으로 못 보내므로 `timeout`이 이 조회의 프로세스 그룹만 19초에 끝내게 한다.
/// Windows 이 컴퓨터는 폴더를 환경 변수로 PowerShell에 넘겨 스크립트 글자에 끼우지 않는다.
///
/// Examples
/// --------
/// | 환경              | 호스트  | 프로그램                                                       |
/// |-------------------|---------|----------------------------------------------------------------|
/// | 이 컴퓨터         | Linux   | `/bin/bash -lic <script> paddock-usage <폴더>`                 |
/// | WSL(Debian Saved) | Windows | `wsl.exe --distribution "Debian Saved" --exec /bin/bash -lic …` |
/// | 이 컴퓨터         | Windows | `powershell.exe … -EncodedCommand <agy usage>`                 |
pub fn agy_usage_command(
    env: &AgyEnv,
    host_is_windows: bool,
) -> Invocation {
    let env_remove: Vec<String> = AUTH_ENV.iter().map(ToString::to_string).collect();
    let is_wsl = env.runtime == Runtime::Wsl;
    if is_wsl || !host_is_windows {
        let launcher = if is_wsl { "timeout --signal=TERM --kill-after=2s 19s " } else { "" };
        // 폴더는 위치 인자($1)로 받아 `--gemini_dir=<폴더>` 한 단어로 붙인다.
        let folder_flag = if env.gemini_dir.is_some() { "--gemini_dir=\"$1\" " } else { "" };
        let script =
            format!("unset {}; exec {launcher}agy --log-file /dev/null {folder_flag}usage --json", AUTH_ENV.join(" "));
        let mut args = vec!["-lic".to_string(), script, "paddock-usage".to_string()];
        args.extend(env.gemini_dir.clone());
        let program;
        if is_wsl {
            program = "wsl.exe".to_string();
            let mut wsl_args: Vec<String> = Vec::new();
            if let Some(distribution) = env.wsl_distribution.as_deref().filter(|name| !name.is_empty()) {
                wsl_args.extend(["--distribution".to_string(), distribution.to_string()]);
            }
            wsl_args.extend(["--exec".to_string(), "/bin/bash".to_string()]);
            wsl_args.append(&mut args);
            args = wsl_args;
        } else {
            program = "/bin/bash".to_string();
        }
        Invocation {
            program,
            args,
            cwd: None,
            env_set: Vec::new(),
            env_remove,
            own_process_group: !is_wsl,
            kill_tree: false,
        }
    } else {
        let folder_flag = if env.gemini_dir.is_some() { " \"--gemini_dir=$env:PADDOCK_AGY_FOLDER\"" } else { "" };
        let script = format!(
            "$ErrorActionPreference = \"Stop\"; $cli = Get-Command agy -CommandType Application -ErrorAction Stop | Select-Object -First 1; & $cli.Source --log-file NUL{folder_flag} usage --json"
        );
        Invocation {
            program: "powershell.exe".to_string(),
            args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-EncodedCommand"]
                .into_iter()
                .map(str::to_string)
                .chain(std::iter::once(encode_powershell(&script)))
                .collect(),
            cwd: None,
            env_set: env.gemini_dir.iter().map(|folder| ("PADDOCK_AGY_FOLDER".to_string(), folder.clone())).collect(),
            env_remove,
            own_process_group: false,
            kill_tree: true,
        }
    }
}

/// `agy usage --json` 출력에서 한도 창을 읽는다.
///
/// 셸 설정이 앞에 찍은 줄은 건너뛰고, `{`로 시작해 JSON으로 읽히는 첫 줄만 쓴다. 그 줄의 `command.data.groups[].buckets[]`가 창이다.
/// 사용률은 `(1 - remaining_fraction) * 100`을 0~100으로 자른 값이다. 이름표가 같은 창이 여럿이면(모델 묶음이 여럿)
/// 가장 많이 쓴 것 하나만 남긴다 — 먼저 막히는 한도가 그것이다. 모양이 다르거나 창이 하나도 없으면 실패다(값을 추측해 채우지 않는다).
///
/// Examples
/// --------
/// | 출력                                              | 결과                   |
/// |---------------------------------------------------|------------------------|
/// | `weekly` 창 remaining 0.99, reset_time RFC 3339   | `week 1%` + 초기화 시각 |
/// | 셸 출력 한 줄 + JSON 한 줄                        | JSON 줄만 읽음         |
/// | 같은 이름표 둘(remaining 0.9·0.4)                 | 많이 쓴 쪽(60%)        |
/// | remaining 1.5 / -0.5                              | 0% / 100%              |
/// | 빈 출력, `groups` 없음, `status`가 SUCCESS 아님   | 실패                   |
pub fn agy_usage_reading(
    output: &str,
    now_seconds: i64,
) -> Result<Reading, LookupFailed> {
    let message = output
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with('{'))
        .find_map(|line| serde_json::from_str::<Value>(line).ok());
    let succeeded = message
        .as_ref()
        .and_then(|message| message.get("status"))
        .is_none_or(|status| status.as_str() == Some("SUCCESS"));
    let groups = message
        .as_ref()
        .and_then(|message| message.pointer("/command/data/groups"))
        .and_then(Value::as_array)
        .filter(|_| succeeded);
    let mut windows: Vec<UsageWindow> = Vec::new();
    for bucket in groups.into_iter().flatten().filter_map(|group| group.get("buckets")?.as_array()).flatten() {
        let label = bucket.get("window").and_then(Value::as_str).filter(|name| !name.is_empty());
        let reset = bucket
            .get("reset_time")
            .and_then(Value::as_str)
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            // 미사용 버킷은 Unix epoch 0(`1970-01-01T00:00:00Z`)을 준다. 이를 과거 초기화 시각으로 두면 `current_windows`가 사용량을 0%로 덮는다.
            .filter(|time| time.timestamp() > 0)
            .map_or(Reset::Unknown, |time| Reset::At(time.timestamp()));
        let has_identity =
            matches!(reset, Reset::At(_)) || bucket.get("id").and_then(Value::as_str).is_some_and(|id| !id.is_empty());
        // Go/proto3 JSON(`omitempty`)은 `remaining_fraction`이 0.0(할당량 100% 소진)일 때 키 자체를 생략한다.
        let remaining = match bucket.get("remaining_fraction") {
            Some(value) => value.as_f64().filter(|value| value.is_finite()),
            None if has_identity => Some(0.0),
            None => None,
        };
        if let (Some(label), Some(remaining)) = (label, remaining) {
            let window = UsageWindow {
                label: if label == "weekly" { "week".to_string() } else { label.to_string() },
                used: ((1.0 - remaining) * 100.0).clamp(0.0, 100.0).round() as i64,
                reset,
            };
            match windows.iter_mut().find(|found| found.label == window.label) {
                Some(found) if window.used > found.used => *found = window,
                Some(_) => {}
                None => windows.push(window),
            }
        }
    }
    windows.sort_by_key(|window| window_order(&window.label));
    if windows.is_empty() {
        Err(LookupFailed)
    } else {
        Ok(Reading { windows, updated_at: Some(now_seconds), ..Reading::default() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"All models","buckets":[{"id":"weekly-all","name":"Weekly","window":"weekly","remaining_fraction":0.99,"reset_time":"2026-12-13T12:07:31Z"}]}]}}}"#;

    fn env(
        runtime: Runtime,
        distribution: Option<&str>,
        folder: Option<&str>,
    ) -> AgyEnv {
        AgyEnv {
            runtime,
            wsl_distribution: distribution.map(str::to_string),
            gemini_dir: folder.map(str::to_string),
            data_dir: String::new(),
        }
    }

    fn reset_of(text: &str) -> Reset {
        Reset::At(DateTime::parse_from_rfc3339(text).unwrap().timestamp())
    }

    #[test]
    fn test_the_measured_output_gives_one_week_window_with_its_reset_time() {
        let reading = agy_usage_reading(SAMPLE, 1_000).unwrap();
        assert_eq!(
            reading.windows,
            vec![UsageWindow { label: "week".to_string(), used: 1, reset: reset_of("2026-12-13T12:07:31Z") }]
        );
        assert_eq!(reading.updated_at, Some(1_000));
    }

    #[test]
    fn test_shell_output_before_the_json_line_is_skipped() {
        let output = format!("welcome {{not json\n\n{SAMPLE}\n");
        assert_eq!(agy_usage_reading(&output, 0).unwrap().windows.len(), 1);
    }

    #[test]
    fn test_empty_output_or_a_missing_groups_list_fails() {
        for output in [
            "",
            "Error: Please sign in",
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{}}}"#,
            r#"{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#,
            r#"{"status":"ERROR","command":{"data":{"groups":[{"buckets":[{"window":"weekly","remaining_fraction":0.5}]}]}}}"#,
        ] {
            assert_eq!(agy_usage_reading(output, 0), Err(LookupFailed), "{output}");
        }
    }

    #[test]
    fn test_windows_with_the_same_label_keep_the_most_used_one() {
        let output = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"window":"weekly","remaining_fraction":0.9,"reset_time":"2026-12-13T00:00:00Z"}]},{"buckets":[{"window":"weekly","remaining_fraction":0.4,"reset_time":"2026-12-14T00:00:00Z"},{"window":"5h","remaining_fraction":0.75}]}]}}}"#;
        let windows = agy_usage_reading(output, 0).unwrap().windows;
        assert_eq!(
            windows,
            vec![
                UsageWindow { label: "5h".to_string(), used: 25, reset: Reset::Unknown },
                UsageWindow { label: "week".to_string(), used: 60, reset: reset_of("2026-12-14T00:00:00Z") },
            ]
        );
    }

    #[test]
    fn test_a_fraction_outside_zero_to_one_is_cut_to_the_zero_to_hundred_range() {
        let output = r#"{"command":{"data":{"groups":[{"buckets":[{"window":"a","remaining_fraction":1.5},{"window":"b","remaining_fraction":-0.5}]}]}}}"#;
        let windows = agy_usage_reading(output, 0).unwrap().windows;
        assert_eq!(windows.iter().map(|window| window.used).collect::<Vec<_>>(), vec![0, 100]);
    }

    #[test]
    fn test_an_exhausted_bucket_with_omitted_remaining_fraction_reports_100_percent_and_epoch_zero_reset_is_unknown() {
        // Go/proto3 omitempty로 `remaining_fraction: 0`이 생략된 소진 버킷은 다른 그룹의 0%에 가려지지 않고 100%로 읽힌다.
        let output = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.6,"reset_time":"2026-12-14T17:02:15Z"},{"id":"gemini-5h","window":"5h","reset_time":"2026-12-07T22:02:15Z"}]},{"name":"Claude and GPT models","buckets":[{"id":"3p-weekly","window":"weekly","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"},{"id":"3p-5h","window":"5h","remaining_fraction":1,"reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;
        let reading = agy_usage_reading(output, 1_000).unwrap();
        assert_eq!(
            reading.windows,
            vec![
                UsageWindow { label: "5h".to_string(), used: 100, reset: reset_of("2026-12-07T22:02:15Z") },
                UsageWindow { label: "week".to_string(), used: 40, reset: reset_of("2026-12-14T17:02:15Z") },
            ]
        );
        // 미사용 버킷의 epoch 0(`1970-01-01T00:00:00Z`)은 `Reset::Unknown`이라 `current_windows`가 사용량을 0%로 덮지 않는다.
        let epoch_zero = r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"id":"gemini-5h","window":"5h","reset_time":"1970-01-01T00:00:00Z"}]}]}}}"#;
        let parsed = agy_usage_reading(epoch_zero, 1_000).unwrap();
        assert_eq!(parsed.windows, vec![UsageWindow { label: "5h".to_string(), used: 100, reset: Reset::Unknown }]);
        assert_eq!(crate::usage_model::current_windows(&parsed.windows, 2_000_000_000)[0].used, 100);
        // `remaining_fraction`이 숫자가 아니거나 식별자도 없는 깨진 버킷은 100%로 오판하지 않는다.
        for bad in [
            r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":"bad"}]}]}}}"#,
            r#"{"status":"SUCCESS","command":{"data":{"groups":[{"buckets":[{"window":"5h"}]}]}}}"#,
        ] {
            assert_eq!(agy_usage_reading(bad, 0), Err(LookupFailed), "{bad}");
        }
    }

    #[test]
    fn test_the_unix_command_passes_the_folder_as_a_positional_argument_and_drops_login_bypass_variables() {
        let invocation = agy_usage_command(&env(Runtime::Native, None, Some("/x/it's here")), false);
        assert_eq!(invocation.program, "/bin/bash");
        assert_eq!(invocation.args[0], "-lic");
        assert!(invocation.args[1].contains("agy --log-file /dev/null --gemini_dir=\"$1\" usage --json"));
        assert!(invocation.args[1].starts_with("unset ANTHROPIC_API_KEY"));
        assert!(invocation.args[1].contains("GEMINI_API_KEY"));
        assert!(!invocation.args[1].contains("it's here"), "the folder is not part of the script text");
        assert_eq!(invocation.args[2..], ["paddock-usage".to_string(), "/x/it's here".to_string()]);
        assert!(invocation.env_remove.contains(&"GEMINI_API_KEY".to_string()));
        assert!(invocation.env_set.is_empty());
        assert!(invocation.own_process_group);
    }

    #[test]
    fn test_the_default_folder_has_no_folder_argument() {
        let invocation = agy_usage_command(&env(Runtime::Native, None, None), false);
        assert!(!invocation.args[1].contains("--gemini_dir"));
        assert_eq!(invocation.args.len(), 3);
    }

    #[test]
    fn test_the_wsl_command_runs_through_wsl_exe_with_a_timeout_prefix() {
        let invocation = agy_usage_command(&env(Runtime::Wsl, Some("Debian Saved"), Some("/home/me/f")), true);
        assert_eq!(invocation.program, "wsl.exe");
        assert_eq!(
            invocation.args[..5],
            ["--distribution", "Debian Saved", "--exec", "/bin/bash", "-lic"].map(str::to_string)
        );
        assert!(invocation.args[5].contains("exec timeout --signal=TERM --kill-after=2s 19s agy --log-file /dev/null"));
        assert_eq!(invocation.args[7], "/home/me/f");
        assert!(!invocation.own_process_group);
    }

    #[test]
    fn test_the_windows_command_hands_the_folder_over_in_an_environment_variable() {
        let invocation = agy_usage_command(&env(Runtime::Native, None, Some("C:\\Users\\me\\f")), true);
        assert_eq!(invocation.program, "powershell.exe");
        assert_eq!(invocation.env_set, vec![("PADDOCK_AGY_FOLDER".to_string(), "C:\\Users\\me\\f".to_string())]);
        assert!(invocation.kill_tree);
        let default_folder = agy_usage_command(&env(Runtime::Native, None, None), true);
        assert!(default_folder.env_set.is_empty());
    }
}
