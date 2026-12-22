//! Antigravity(agy) 대화를 알아내고 다른 계정 폴더로 넘기는 순수 규칙.
//!
//! agy는 대화 식별자를 프로세스 기록으로 남기지 않는다. 대신 열고 있는 대화마다 `<gemini 폴더>/antigravity-cli/presence/<대화 ID>.lock`을
//! 파일 잠금으로 쥐므로, 앞쪽 agy 프로세스가 열어 둔 파일 목록에서 그 경로를 읽으면 지금의 대화와 계정 폴더를 알 수 있다.
//! 대화를 다른 계정으로 넘기는 일은 대화 파일이 있는 환경 안에서 고정 sh 스크립트 하나가 한다(원본은 읽기만 하고 대상에만 쓴다).
//! 이 모듈은 경로 해석, 그 스크립트와 실행 명령, 종료 코드의 뜻, 사용자에게 보일 문장을 쥔다.
use crate::agent_resume::is_session_id;
use crate::codex_usage::Invocation;

/// agy 저장 구조의 폴더 이름. 계정 폴더(`--gemini_dir`) 아래에 대화별 파일이 놓인다.
pub struct AgyFolders;

impl AgyFolders {
    /// 계정 폴더 바로 아래의 agy 자료 폴더.
    pub const DATA: &'static str = "antigravity-cli";
    /// 열린 대화마다 잠금 파일(`<대화 ID>.lock`)이 놓이는 폴더.
    pub const PRESENCE: &'static str = "presence";
}

/// 앞쪽 agy가 열고 있는 대화 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyPresence {
    /// agy의 계정 폴더(`--gemini_dir` 값, 기본은 `$HOME/.gemini`).
    pub gemini_dir: String,
    pub session_id: String,
}

/// 열린 파일의 경로가 agy의 대화 잠금 파일이면 그 대화와 계정 폴더를 돌려준다. 아니면 None이다.
///
/// 지워진 파일(` (deleted)`가 붙은 링크)·대화 ID 모양이 아닌 이름·다른 폴더 이름·상대 경로는 모두 None이다.
///
/// Examples
/// --------
/// | 경로                                                       | 결과                                  |
/// |------------------------------------------------------------|---------------------------------------|
/// | `/home/me/.gemini/antigravity-cli/presence/<id>.lock`    | 계정 폴더 `/home/me/.gemini`, 그 대화 |
/// | `/a/b/antigravity-cli/presence/<id>.lock (deleted)`      | None                                  |
/// | `/home/me/.gemini/antigravity-cli/presence/notes.lock`   | None                                  |
/// | `/home/me/.gemini/other/presence/<id>.lock`              | None                                  |
/// | `antigravity-cli/presence/<id>.lock`(상대 경로)          | None                                  |
pub fn parse_presence_lock(path: &str) -> Option<AgyPresence> {
    let mut found = None;
    if path.starts_with('/') && !path.chars().any(|character| character < ' ' || character == '\u{7f}') {
        let mut parts = path.rsplitn(4, '/');
        let file = parts.next().unwrap_or("");
        let presence = parts.next().unwrap_or("");
        let data = parts.next().unwrap_or("");
        let gemini_dir = parts.next().unwrap_or("");
        let session_id = file.strip_suffix(".lock").filter(|id| is_session_id(id));
        if let Some(session_id) = session_id
            && presence == AgyFolders::PRESENCE
            && data == AgyFolders::DATA
            && !gemini_dir.is_empty()
        {
            found = Some(AgyPresence { gemini_dir: gemini_dir.to_string(), session_id: session_id.to_string() });
        }
    }
    found
}

/// 열린 파일 경로들 가운데 대화 잠금 파일이 정확히 하나일 때만 그 경로를 돌려준다. 없거나 서로 다른 둘 이상이면 None이다.
///
/// agy는 한 프로세스 안에서 대화를 바꿀 수 있어 잠금이 둘 보이면 어느 쪽이 지금의 대화인지 알 수 없다 — 추측하지 않는다.
/// 같은 잠금 파일을 여러 번 열어 둔 것은 하나로 센다.
///
/// Examples
/// --------
/// | 열린 파일                                | 결과                    |
/// |------------------------------------------|-------------------------|
/// | 대화 잠금 하나 + 로그 파일               | 그 잠금 경로            |
/// | 같은 잠금 두 번                          | 그 잠금 경로            |
/// | 서로 다른 잠금 둘                        | None                    |
/// | 잠금 없음                                | None                    |
pub fn single_presence_lock<S: AsRef<str>>(paths: &[S]) -> Option<String> {
    let mut locks: Vec<&str> =
        paths.iter().map(AsRef::as_ref).filter(|path| parse_presence_lock(path).is_some()).collect();
    locks.sort_unstable();
    locks.dedup();
    if locks.len() == 1 { locks.first().map(|path| (*path).to_string()) } else { None }
}

/// 대화를 넘기는 스크립트의 실행 방식.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferMode {
    /// 아무것도 쓰지 않고 넘길 수 있는지만 점검한다(agy를 멈추기 전).
    Check,
    /// 대상 계정 폴더에 사본을 만든다(agy를 멈춘 뒤).
    Copy,
}

impl TransferMode {
    /// 스크립트의 첫 인자.
    fn argument(self) -> &'static str {
        match self {
            Self::Check => "check",
            Self::Copy => "copy",
        }
    }

    /// 이 방식이 끝나기를 기다리는 최대 시간(초). 넘으면 실행기가 끝낸다.
    pub fn limit_seconds(self) -> u64 {
        match self {
            Self::Check => AgyTransfer::CHECK_LIMIT_SECONDS,
            Self::Copy => AgyTransfer::COPY_LIMIT_SECONDS,
        }
    }
}

/// 대화 넘기기의 한도·종료 코드·문장.
pub struct AgyTransfer;

impl AgyTransfer {
    /// 점검이 끝나기를 기다리는 최대 시간(초).
    pub const CHECK_LIMIT_SECONDS: u64 = 30;
    /// 복사가 끝나기를 기다리는 최대 시간(초). 대화 하나가 수십~백 MB라 여유를 둔다.
    pub const COPY_LIMIT_SECONDS: u64 = 120;
    /// 원본 대화 파일이 없다.
    pub const EXIT_MISSING: i32 = 10;
    /// 대화 파일 경로 어딘가가 링크이거나 파일 종류가 틀리다.
    pub const EXIT_REDIRECTED: i32 = 11;
    /// 대상 계정이 로그인돼 있지 않다.
    pub const EXIT_NOT_SIGNED_IN: i32 = 12;
    /// 대상 계정의 agy가 이 대화를 이미 열고 있다.
    pub const EXIT_TARGET_OPEN: i32 = 13;
    /// 대상 계정에 더 새로운 같은 대화가 있다.
    pub const EXIT_TARGET_NEWER: i32 = 14;
    /// 대상 폴더의 빈 공간이 모자란다.
    pub const EXIT_NO_SPACE: i32 = 15;
    /// 멈춘 뒤에도 원본 대화를 아직 쓰는 프로세스가 있다.
    pub const EXIT_SOURCE_BUSY: i32 = 16;
    pub const TARGET_OPEN: &'static str = "The selected account already has this conversation open in another terminal. Close it there first; this terminal has not been changed.";
    pub const TARGET_NEWER: &'static str = "The selected account has a newer copy of this conversation. Nothing was copied and this terminal has not been changed.";
    pub const NOT_SIGNED_IN: &'static str = "Sign in to the selected account first: open it in a new terminal, sign in, then try again. This terminal has not been changed.";
    pub const NO_SPACE: &'static str =
        "Not enough free disk space to copy this conversation. This terminal has not been changed.";
    /// 점검 단계의 그 밖의 실패(스크립트가 돌지 못함·시간 초과·알 수 없는 코드).
    pub const NOT_CHECKED: &'static str =
        "The conversation could not be checked for copying. This terminal has not been changed.";

    /// 멈춘 뒤 원본을 아직 쓰는 프로세스가 있을 때의 문장.
    ///
    /// Examples
    /// --------
    /// | session_id | 결과                                                                                                                       |
    /// |------------|----------------------------------------------------------------------------------------------------------------------------|
    /// | `abc`    | `Antigravity stopped, but the conversation is still in use. Nothing was copied. Run agy --conversation abc to continue here.` |
    pub fn source_busy(session_id: &str) -> String {
        format!(
            "Antigravity stopped, but the conversation is still in use. Nothing was copied. Run agy --conversation {session_id} to continue here."
        )
    }

    /// 멈춘 뒤 복사에 실패했거나 시간이 지났을 때의 문장. 원본은 어떤 경우에도 바뀌지 않는다.
    pub fn copy_failed(session_id: &str) -> String {
        format!(
            "The conversation could not be copied; the original is unchanged. Run agy --conversation {session_id} to continue here."
        )
    }

    /// 점검 종료 코드를 사용자에게 보일 문장으로 바꾼다. 0이면 None이다(넘길 수 있다).
    /// 원본 없음(`EXIT_MISSING`)과 링크(`EXIT_REDIRECTED`)는 Claude 경로와 같은 문장을 쓰도록 호출자가 문장을 넘긴다.
    ///
    /// Examples
    /// --------
    /// | 종료 코드 | 결과                 |
    /// |-----------|----------------------|
    /// | 0         | None                 |
    /// | 10        | `missing` 인자     |
    /// | 11        | `redirected` 인자  |
    /// | 12~15     | 각 상황의 문장       |
    /// | 그 밖     | `NOT_CHECKED`      |
    pub fn check_message(
        code: i32,
        missing: &str,
        redirected: &str,
    ) -> Option<String> {
        match code {
            0 => None,
            Self::EXIT_MISSING => Some(missing.to_string()),
            Self::EXIT_REDIRECTED => Some(redirected.to_string()),
            Self::EXIT_NOT_SIGNED_IN => Some(Self::NOT_SIGNED_IN.to_string()),
            Self::EXIT_TARGET_OPEN => Some(Self::TARGET_OPEN.to_string()),
            Self::EXIT_TARGET_NEWER => Some(Self::TARGET_NEWER.to_string()),
            Self::EXIT_NO_SPACE => Some(Self::NO_SPACE.to_string()),
            _ => Some(Self::NOT_CHECKED.to_string()),
        }
    }

    /// 복사 종료 코드를 사용자에게 보일 문장으로 바꾼다. 0이면 None이다. agy는 이미 멈춘 뒤이므로 이어 여는 명령을 함께 알린다.
    ///
    /// Examples
    /// --------
    /// | 종료 코드 | 결과            |
    /// |-----------|-----------------|
    /// | 0         | None            |
    /// | 16        | `source_busy` |
    /// | 그 밖     | `copy_failed` |
    pub fn copy_message(
        code: i32,
        session_id: &str,
    ) -> Option<String> {
        match code {
            0 => None,
            Self::EXIT_SOURCE_BUSY => Some(Self::source_busy(session_id)),
            _ => Some(Self::copy_failed(session_id)),
        }
    }

    /// 복사가 도는 동안 상태 줄에 보일 문장.
    ///
    /// Examples
    /// --------
    /// | label  | 결과                                  |
    /// |--------|---------------------------------------|
    /// | `Work` | `Copying the conversation to Work…` |
    pub fn progress(label: &str) -> String {
        format!("Copying the conversation to {label}\u{2026}")
    }
}

/// 대화 넘기기 스크립트의 입력.
pub struct TransferInput<'a> {
    pub mode: TransferMode,
    /// 원본 계정 폴더(그 환경의 경로). None이면 스크립트가 `$HOME/.gemini`를 쓴다.
    pub source_folder: Option<&'a str>,
    /// 대상 계정 폴더(그 환경의 경로).
    pub target_folder: &'a str,
    pub session_id: &'a str,
    /// Windows 앱에서 WSL 안으로 보낼 때 그 배포판. `Some("")`는 기본 배포판이다. None이면 이 컴퓨터에서 직접 실행한다.
    pub wsl_distribution: Option<&'a str>,
}

/// 대화 넘기기 스크립트를 실행하는 명령.
///
/// 이 컴퓨터는 `sh -c`, WSL은 `wsl.exe --exec timeout … sh -c`다. WSL은 `wsl.exe`가 Linux 자식에게 신호를 안정적으로 못 보내므로
/// `timeout`이 스크립트의 프로세스 그룹만 제한 시간에 끝낸다. 경로와 대화 ID는 위치 인자로만 넘어가 셸 글자가 되지 않는다.
///
/// Examples
/// --------
/// | wsl_distribution | 프로그램   | 인자 앞부분                                                                         |
/// |------------------|------------|-------------------------------------------------------------------------------------|
/// | None             | `sh`     | `-c <script> paddock-transfer copy <원본> <대상> <ID>`                            |
/// | `Some("Ubuntu")` | `wsl.exe` | `--distribution Ubuntu --exec timeout … sh -c <script> paddock-transfer …`        |
pub fn transfer_command(input: &TransferInput) -> Invocation {
    let script_args = [
        "-c".to_string(),
        TRANSFER_SCRIPT.to_string(),
        "paddock-transfer".to_string(),
        input.mode.argument().to_string(),
        input.source_folder.unwrap_or("").to_string(),
        input.target_folder.to_string(),
        input.session_id.to_string(),
    ];
    let (program, args) = match input.wsl_distribution {
        Some(distribution) => {
            let mut args: Vec<String> = Vec::new();
            if !distribution.is_empty() {
                args.extend(["--distribution".to_string(), distribution.to_string()]);
            }
            args.extend([
                "--exec".to_string(),
                "timeout".to_string(),
                "--signal=TERM".to_string(),
                "--kill-after=5s".to_string(),
                format!("{}s", input.mode.limit_seconds()),
                "sh".to_string(),
            ]);
            args.extend(script_args);
            ("wsl.exe".to_string(), args)
        }
        None => ("sh".to_string(), script_args.to_vec()),
    };
    Invocation {
        program,
        args,
        cwd: None,
        env_set: Vec::new(),
        env_remove: Vec::new(),
        own_process_group: input.wsl_distribution.is_none(),
        kill_tree: false,
    }
}

/// 대화를 다른 계정 폴더로 넘기는 sh 스크립트. 위치 인자는 `방식(check|copy) 원본폴더 대상폴더 대화ID`다.
///
/// 건드리는 곳은 대화 ID가 들어 있는 경로뿐이다: `conversations/<ID>.db*`·`brain/<ID>`와 대상의 `paddock-transfer/<ID>.*`.
/// 색인·캐시·설정·잠금 파일·로그인 정보 파일은 읽지도 쓰지도 않는다(로그인 정보 파일은 있는지만 본다). 삭제도 `paddock-transfer/<ID>.*` 안으로만 한정한다.
/// 원본에는 쓰지 않는다. 멈춘 agy가 남긴 `-wal`은 함께 옮기고 `-shm`은 옮기지 않는다.
///
/// | 종료 코드 | 뜻 |
/// |-----------|----|
/// | 0  | 점검 통과 또는 복사 완료(대상이 같은 수정 시각이면 아무것도 만들지 않고 완료) |
/// | 2  | 인자가 틀림(대화 ID 모양·상대 경로·같은 폴더) |
/// | 10 | 원본 `.db`가 일반 파일이 아님 |
/// | 11 | 경로에 링크가 있거나 파일 종류가 틀림 |
/// | 12 | 대상 계정이 로그인돼 있지 않음 |
/// | 13 | 대상 계정이 이 대화를 열고 있음(잠금이 잡혀 있음) |
/// | 14 | 대상의 같은 대화가 더 새로움 |
/// | 15 | 대상 폴더의 빈 공간이 모자람 |
/// | 16 | 원본 잠금을 3초 안에 얻지 못함(아직 쓰는 프로세스가 있음) |
/// | 17 | 복사 실패, 또는 복사 동안 원본의 크기·수정 시각이 바뀜 |
/// | 18 | `flock` 명령이 없음 |
///
/// 대상에 옛 사본이 있으면 `paddock-transfer/<ID>.replaced/`에 한 세대만 보관한 뒤 바꾼다. 보관은 `<ID>.replaced.tmp/`로 먼저 옮겼다가 이름을 바꾸는 순서이고,
/// `<ID>.replaced.tmp/`는 "아직 보관을 마치지 못한 대상의 원래 파일"이라 절대 지우지 않는다: 다음 복사가 시작할 때(원본 잠금을 쥔 뒤) 그 안의 파일을 대상 제자리로 되돌리고
/// (제자리에 같은 이름이 이미 있으면 덮지 않고 17), 보관 중 `mv`가 실패해도 같은 되돌리기를 한 뒤 17로 끝낸다. 점검은 되돌리지 않고 그 안의 파일까지 포함해 대상의 시각을 판정한다.
/// 교체 표지 파일(`<ID>.replacing`)은 보관을 마친 뒤 새 파일을 옮기기 전에 만들고 모두 옮긴 뒤 지운다. 새 파일은 brain, wal, db 순으로 옮기므로 db가 대상에 있으면
/// 사본은 완성된 것이다: 표지만 지우고 평소처럼 시각을 비교한다. 표지가 있는데 대상 db가 없으면 남은 조각(wal·shm·brain)만 미완성으로 치운다(보관본은 둔다).
/// 점검(check)은 같은 판정을 하되 아무것도 만들거나 지우지 않는다. 복사 중에는 대상의 `presence/<ID>.lock`(있을 때)과 원본의 잠금을 끝날 때까지 쥐고, 자식 프로세스에는 넘기지 않는다.
/// 우리가 만든 사본(`incoming`·`partial`·이전 `replaced`)은 안에 쓰기 권한 없는 폴더가 있어도 지울 수 있게 그 안에서만 `chmod -R u+rwX` 뒤 지운다.
pub const TRANSFER_SCRIPT: &str = r#"mode=$1
src=$2
tgt=$3
id=$4
umask 077
case $id in ????????-????-????-????-????????????) ;; *) exit 2;; esac
case $id in *[!0-9a-fA-F-]*) exit 2;; esac
case $mode in check|copy) ;; *) exit 2;; esac
[ -n "$src" ] || src=${HOME:-/nonexistent}/.gemini
case $src in /*) ;; *) exit 2;; esac
case $tgt in /*) ;; *) exit 2;; esac
command -v flock >/dev/null 2>&1 || exit 18
S=$src/antigravity-cli
T=$tgt/antigravity-cli
D=$T/paddock-transfer
if [ "$S" -ef "$T" ]; then exit 2; fi
nolink() { if [ -L "$1" ]; then exit 11; fi; }
for p in "$S" "$S/conversations" "$S/brain" "$S/presence" "$S/conversations/$id.db" "$S/conversations/$id.db-wal" "$S/brain/$id" "$T" "$T/conversations" "$T/brain" "$T/presence" "$D" "$T/conversations/$id.db" "$T/conversations/$id.db-wal" "$T/conversations/$id.db-shm" "$T/brain/$id" "$D/$id.incoming" "$D/$id.replaced" "$D/$id.replaced.tmp" "$D/$id.partial" "$D/$id.replacing"; do nolink "$p"; done
[ -f "$S/conversations/$id.db" ] || exit 10
if [ -e "$S/conversations/$id.db-wal" ] && [ ! -f "$S/conversations/$id.db-wal" ]; then exit 11; fi
if [ -e "$S/brain/$id" ] && [ ! -d "$S/brain/$id" ]; then exit 11; fi
[ -f "$T/antigravity-oauth-token" ] || exit 12
I=$D/$id.incoming
R=$D/$id.replaced
X=$D/$id.replaced.tmp
P=$D/$id.partial
M=$D/$id.replacing
discard() { chmod -R u+rwX "$@" 2>/dev/null; rm -rf "$@"; }
restore() {
  [ -d "$X" ] || return 0
  for f in db db-wal db-shm; do
    if [ -e "$X/$id.$f" ]; then
      if [ -e "$T/conversations/$id.$f" ]; then return 1; fi
      mv "$X/$id.$f" "$T/conversations/$id.$f" || return 1
    fi
  done
  if [ -e "$X/brain" ]; then
    if [ -e "$T/brain/$id" ]; then return 1; fi
    mv "$X/brain" "$T/brain/$id" || return 1
  fi
  rmdir "$X" || return 1
  return 0
}
fail() { restore; discard "$I"; exit 17; }
if [ "$mode" = copy ]; then
  if [ -e "$T/presence/$id.lock" ]; then exec 8<"$T/presence/$id.lock" || exit 17; flock -n 8 || exit 13; fi
  if [ -e "$S/presence/$id.lock" ]; then
    exec 9<"$S/presence/$id.lock" || exit 17
    n=0
    until flock -n 9; do n=$((n + 1)); [ "$n" -lt 20 ] || exit 16; sleep 0.15 8<&- 9<&-; done
  fi
elif [ -e "$T/presence/$id.lock" ]; then
  flock -n "$T/presence/$id.lock" true || exit 13
fi
if [ "$mode" = copy ] && [ -d "$X" ]; then restore || exit 17; fi
if [ -e "$M" ]; then
  if [ -e "$T/conversations/$id.db" ]; then
    if [ "$mode" = copy ]; then rm -f "$M"; discard "$I"; fi
  elif [ "$mode" = copy ]; then
    discard "$P"; mkdir "$P" || fail
    for f in db-wal db-shm; do if [ -e "$T/conversations/$id.$f" ]; then mv "$T/conversations/$id.$f" "$P/" || fail; fi; done
    if [ -e "$T/brain/$id" ]; then mv "$T/brain/$id" "$P/brain" || fail; fi
    discard "$P"
    rm -f "$M"
  fi
fi
mt() { if [ -e "$1" ]; then stat -c %Y "$1" 2>/dev/null || echo 0; else echo 0; fi; }
newest() { n=0; for p in "$@"; do v=$(mt "$p"); if [ "$v" -gt "$n" ]; then n=$v; fi; done; echo "$n"; }
s_time=$(newest "$S/conversations/$id.db" "$S/conversations/$id.db-wal")
if [ -e "$M" ] && [ ! -e "$T/conversations/$id.db" ]; then
  t_time=0
else
  t_time=$(newest "$T/conversations/$id.db" "$T/conversations/$id.db-wal" "$X/$id.db" "$X/$id.db-wal")
fi
if [ "$t_time" -gt "$s_time" ]; then exit 14; fi
same=0
if [ "$t_time" -eq "$s_time" ] && [ "$t_time" -gt 0 ]; then same=1; fi
if [ "$same" = 0 ]; then
  need=$(du -sk "$S/conversations/$id.db" "$S/conversations/$id.db-wal" "$S/brain/$id" 2>/dev/null | awk '{n+=$1} END{print n+0}')
  free=$(df -Pk "$T" 2>/dev/null | awk 'NR==2{print $4}')
  [ "${free:-0}" -ge $((need + 1024)) ] || exit 15
fi
if [ "$mode" = check ] || [ "$same" = 1 ]; then exit 0; fi
mkdir -p "$D" "$T/conversations" "$T/brain" || exit 17
sig() { stat -c '%s %Y' "$1" 2>/dev/null || echo none; }
db_sig=$(sig "$S/conversations/$id.db")
wal_sig=$(sig "$S/conversations/$id.db-wal")
discard "$I"
mkdir "$I" || fail
cp -p "$S/conversations/$id.db" "$I/$id.db" 8<&- 9<&- || fail
if [ -e "$S/conversations/$id.db-wal" ]; then cp -p "$S/conversations/$id.db-wal" "$I/$id.db-wal" 8<&- 9<&- || fail; fi
if [ -e "$S/brain/$id" ]; then cp -a "$S/brain/$id" "$I/brain" 8<&- 9<&- || fail; fi
chmod 600 "$I/$id.db" "$I/$id.db-wal" 2>/dev/null
[ "$(sig "$S/conversations/$id.db")" = "$db_sig" ] || fail
[ "$(sig "$S/conversations/$id.db-wal")" = "$wal_sig" ] || fail
[ "$(sig "$I/$id.db")" = "$db_sig" ] || fail
have=0
for f in db db-wal db-shm; do if [ -e "$T/conversations/$id.$f" ]; then have=1; fi; done
if [ -e "$T/brain/$id" ]; then have=1; fi
if [ "$have" = 1 ]; then
  mkdir "$X" || fail
  for f in db-wal db-shm db; do if [ -e "$T/conversations/$id.$f" ]; then mv "$T/conversations/$id.$f" "$X/" || fail; fi; done
  if [ -e "$T/brain/$id" ]; then mv "$T/brain/$id" "$X/brain" || fail; fi
  discard "$R"
  mv "$X" "$R" || fail
fi
: > "$M" || fail
if [ -e "$I/brain" ]; then mv "$I/brain" "$T/brain/$id" || exit 17; fi
if [ -e "$I/$id.db-wal" ]; then mv "$I/$id.db-wal" "$T/conversations/$id.db-wal" || exit 17; fi
mv "$I/$id.db" "$T/conversations/$id.db" || exit 17
rm -f "$M"
discard "$I"
exit 0"#;

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10";
    const OTHER_ID: &str = "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a11";

    fn lock(
        folder: &str,
        id: &str,
    ) -> String {
        format!("{folder}/antigravity-cli/presence/{id}.lock")
    }

    #[test]
    fn test_c_agy_1_a_presence_lock_path_gives_the_account_folder_and_the_conversation() {
        assert_eq!(
            parse_presence_lock(&lock("/home/me/.gemini", ID)),
            Some(AgyPresence { gemini_dir: "/home/me/.gemini".to_string(), session_id: ID.to_string() })
        );
        // 계정 폴더 이름에 공백·작은따옴표가 있어도 그대로 돌려준다.
        let odd = "/home/me/it's here/.paddock/agent-profiles/a/agy";
        assert_eq!(parse_presence_lock(&lock(odd, ID)).map(|presence| presence.gemini_dir), Some(odd.to_string()));
        for path in [
            format!("{} (deleted)", lock("/home/me/.gemini", ID)),
            "/home/me/.gemini/antigravity-cli/presence/notes.lock".to_string(),
            format!("/home/me/.gemini/antigravity-cli/presence/{ID}.db"),
            format!("/home/me/.gemini/other/presence/{ID}.lock"),
            format!("/home/me/.gemini/antigravity-cli/other/{ID}.lock"),
            format!("antigravity-cli/presence/{ID}.lock"),
            format!("/antigravity-cli/presence/{ID}.lock"),
            lock("/home/me/.gemini\n/x", ID),
            String::new(),
        ] {
            assert_eq!(parse_presence_lock(&path), None, "{path:?}");
        }
    }

    #[test]
    fn test_c_agy_1_only_exactly_one_distinct_lock_names_the_conversation() {
        let one = lock("/home/me/.gemini", ID);
        let two = lock("/home/me/.gemini", OTHER_ID);
        let log = "/home/me/.gemini/antigravity-cli/log/cli.log";
        assert_eq!(single_presence_lock(&[log, one.as_str()]), Some(one.clone()));
        assert_eq!(single_presence_lock(&[one.as_str(), one.as_str()]), Some(one.clone()));
        assert_eq!(single_presence_lock(&[one.as_str(), two.as_str()]), None);
        assert_eq!(single_presence_lock(&[log]), None);
        assert_eq!(single_presence_lock::<&str>(&[]), None);
        let deleted = format!("{one} (deleted)");
        assert_eq!(single_presence_lock(&[deleted.as_str()]), None);
    }

    /// 넘기기 스크립트 시험: 실제 sh·flock·cp로 임시 폴더에서 돌린다(Unix 전용).
    #[cfg(unix)]
    mod script {
        use super::*;

        use std::collections::BTreeMap;
        use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
        use std::path::{Path, PathBuf};
        use std::process::{Command, Stdio};
        use std::time::{Duration, SystemTime};

        /// 임시 폴더 안의 두 계정 폴더(원본·대상). 둘 다 로그인돼 있다(가짜 로그인 정보 파일).
        struct Accounts {
            root: tempfile::TempDir,
            source: PathBuf,
            target: PathBuf,
        }

        impl Accounts {
            fn new() -> Self {
                Self::named("source gemini", "target gemini")
            }

            fn named(
                source: &str,
                target: &str,
            ) -> Self {
                let root = tempfile::tempdir().unwrap();
                let (source, target) = (root.path().join(source), root.path().join(target));
                for (folder, token) in [(&source, "SOURCE-TOKEN"), (&target, "TARGET-TOKEN")] {
                    let data = folder.join("antigravity-cli");
                    for name in ["conversations", "brain", "presence"] {
                        std::fs::create_dir_all(data.join(name)).unwrap();
                    }
                    std::fs::write(data.join("antigravity-oauth-token"), token).unwrap();
                    std::fs::write(data.join("settings.json"), "{}").unwrap();
                }
                Self { root, source, target }
            }

            fn data(
                &self,
                side: &Path,
            ) -> PathBuf {
                side.join("antigravity-cli")
            }

            fn db(
                &self,
                side: &Path,
                id: &str,
            ) -> PathBuf {
                self.data(side).join("conversations").join(format!("{id}.db"))
            }

            /// 원본에 대화를 만든다: 수정 시각은 `age`만큼 과거다.
            fn conversation(
                &self,
                side: &Path,
                id: &str,
                text: &str,
                age: u64,
            ) {
                let db = self.db(side, id);
                std::fs::write(&db, format!("db:{text}")).unwrap();
                set_time(&db, age);
            }

            fn run(
                &self,
                mode: &str,
                id: &str,
            ) -> i32 {
                self.command(mode, id, None).status().unwrap().code().unwrap_or(-1)
            }

            fn command(
                &self,
                mode: &str,
                id: &str,
                path_front: Option<&Path>,
            ) -> Command {
                let mut command = Command::new("sh");
                command
                    .args(["-c", TRANSFER_SCRIPT, "paddock-transfer", mode])
                    .arg(&self.source)
                    .arg(&self.target)
                    .arg(id)
                    .env("HOME", self.root.path())
                    .stdin(Stdio::null());
                if let Some(front) = path_front {
                    command.env("PATH", format!("{}:{}", front.display(), std::env::var("PATH").unwrap()));
                }
                command
            }
        }

        /// 파일의 수정 시각을 지금보다 `age`초 과거로 둔다.
        fn set_time(
            path: &Path,
            age: u64,
        ) {
            let time = SystemTime::now() - Duration::from_secs(age);
            std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
        }

        /// `to`의 수정 시각을 `from`의 실제 수정 시각과 똑같이 둔다. "같은 수정 시각"은 `set_time`을 두 번 불러 만들 수 없다:
        /// 호출마다 '지금'을 새로 읽어, 그 사이에 초가 넘어가거나 벽시계가 뒤로 맞춰지면 두 시각이 달라진다.
        fn set_same_time(
            from: &Path,
            to: &Path,
        ) {
            let time = std::fs::metadata(from).unwrap().modified().unwrap();
            std::fs::File::options().write(true).open(to).unwrap().set_modified(time).unwrap();
        }

        fn modified(path: &Path) -> i64 {
            std::fs::symlink_metadata(path).unwrap().mtime()
        }

        /// 폴더 아래 모든 항목의 모양: 상대 경로 → (종류, 권한, 수정 시각, 내용 또는 링크 대상).
        fn tree(folder: &Path) -> BTreeMap<String, (String, u32, i64, Vec<u8>)> {
            let mut found = BTreeMap::new();
            let mut pending = vec![folder.to_path_buf()];
            while let Some(path) = pending.pop() {
                for entry in std::fs::read_dir(&path).unwrap().flatten() {
                    let path = entry.path();
                    let meta = std::fs::symlink_metadata(&path).unwrap();
                    let relative = path.strip_prefix(folder).unwrap().to_string_lossy().into_owned();
                    let (kind, content) = if meta.file_type().is_symlink() {
                        ("link", std::fs::read_link(&path).unwrap().to_string_lossy().into_owned().into_bytes())
                    } else if meta.is_dir() {
                        pending.push(path.clone());
                        ("dir", Vec::new())
                    } else {
                        ("file", std::fs::read(&path).unwrap())
                    };
                    found.insert(relative, (kind.to_string(), meta.mode() & 0o7777, meta.mtime(), content));
                }
            }
            found
        }

        /// 잠금 파일을 flock으로 쥐고 있는 프로세스 하나를 띄운다. 쥘 때까지 기다린다. 그 프로세스를 끝내면 잠금이 풀린다.
        fn hold_lock(path: &Path) -> std::process::Child {
            std::fs::write(path, "").unwrap();
            let child = Command::new("sh")
                .args(["-c", "exec 9>\"$1\"; flock 9; exec sleep 30", "sh"])
                .arg(path)
                .spawn()
                .unwrap();
            for _ in 0..50 {
                let held = Command::new("flock").args(["-n"]).arg(path).arg("true").status().unwrap().code() != Some(0);
                if held {
                    break;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            child
        }

        #[test]
        fn test_c_agy_5_a_conversation_is_copied_with_its_wal_and_brain_and_the_original_is_never_touched() {
            let accounts = Accounts::named("it's a source", "target with space");
            let source_data = accounts.data(&accounts.source);
            accounts.conversation(&accounts.source, ID, "first", 500);
            let wal = source_data.join("conversations").join(format!("{ID}.db-wal"));
            std::fs::write(&wal, "wal:first").unwrap();
            set_time(&wal, 400);
            std::fs::write(source_data.join("conversations").join(format!("{ID}.db-shm")), "shm").unwrap();
            let brain = source_data.join("brain").join(ID);
            std::fs::create_dir_all(brain.join("scratch").join("deep")).unwrap();
            std::fs::write(brain.join("scratch").join("deep").join("note.md"), "note").unwrap();
            symlink("scratch/deep/note.md", brain.join("link-inside")).unwrap();
            symlink("/nonexistent/outside", brain.join("link-outside")).unwrap();
            let before = tree(&accounts.source);
            assert_eq!(accounts.run("check", ID), 0);
            assert_eq!(accounts.run("copy", ID), 0);
            let target_data = accounts.data(&accounts.target);
            let target_db = accounts.db(&accounts.target, ID);
            assert_eq!(std::fs::read_to_string(&target_db).unwrap(), "db:first");
            assert_eq!(
                std::fs::read_to_string(target_data.join("conversations").join(format!("{ID}.db-wal"))).unwrap(),
                "wal:first"
            );
            assert!(
                !target_data.join("conversations").join(format!("{ID}.db-shm")).exists(),
                "the shm is never copied"
            );
            // 권한은 0600, 수정 시각은 원본 그대로, 브레인 안의 링크는 링크로 복사한다(따라가지 않는다).
            assert_eq!(std::fs::metadata(&target_db).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(modified(&target_db), modified(&accounts.db(&accounts.source, ID)));
            let copied_brain = target_data.join("brain").join(ID);
            assert_eq!(
                std::fs::read_to_string(copied_brain.join("scratch").join("deep").join("note.md")).unwrap(),
                "note"
            );
            assert_eq!(
                std::fs::read_link(copied_brain.join("link-inside")).unwrap(),
                Path::new("scratch/deep/note.md")
            );
            assert_eq!(
                std::fs::read_link(copied_brain.join("link-outside")).unwrap(),
                Path::new("/nonexistent/outside")
            );
            // 원본은 한 바이트·한 시각도 바뀌지 않았고, 옮기는 도중의 폴더·표지는 남지 않는다.
            assert_eq!(tree(&accounts.source), before);
            let leftovers: Vec<String> = tree(&target_data.join("paddock-transfer")).into_keys().collect();
            assert!(leftovers.is_empty(), "{leftovers:?}");
        }

        #[test]
        fn test_c_agy_5_a_db_only_conversation_needs_no_wal_or_brain() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "only", 100);
            assert_eq!(accounts.run("copy", ID), 0);
            let target_data = accounts.data(&accounts.target);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:only");
            assert!(!target_data.join("brain").join(ID).exists());
            assert!(!target_data.join("conversations").join(format!("{ID}.db-wal")).exists());
        }

        #[test]
        fn test_c_agy_5_check_mode_writes_nothing_and_names_each_refusal() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "x", 100);
            let before = (tree(&accounts.source), tree(&accounts.target));
            assert_eq!(accounts.run("check", ID), 0);
            assert_eq!((tree(&accounts.source), tree(&accounts.target)), before, "check mode creates nothing");
            // 원본이 없으면 10, 대상이 로그인돼 있지 않으면 12.
            assert_eq!(accounts.run("check", OTHER_ID), AgyTransfer::EXIT_MISSING);
            std::fs::remove_file(accounts.data(&accounts.target).join("antigravity-oauth-token")).unwrap();
            assert_eq!(accounts.run("check", ID), AgyTransfer::EXIT_NOT_SIGNED_IN);
            assert_eq!(accounts.run("copy", ID), AgyTransfer::EXIT_NOT_SIGNED_IN);
            assert!(!accounts.data(&accounts.target).join("paddock-transfer").exists());
        }

        #[test]
        fn test_c_agy_5_an_older_copy_in_the_target_is_replaced_and_kept_one_generation_only() {
            let accounts = Accounts::new();
            let target_data = accounts.data(&accounts.target);
            accounts.conversation(&accounts.target, ID, "target-old", 900);
            std::fs::write(target_data.join("conversations").join(format!("{ID}.db-shm")), "stale-shm").unwrap();
            std::fs::create_dir_all(target_data.join("brain").join(ID)).unwrap();
            std::fs::write(target_data.join("brain").join(ID).join("old.md"), "old-brain").unwrap();
            accounts.conversation(&accounts.source, ID, "source-1", 500);
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:source-1");
            assert!(
                !target_data.join("conversations").join(format!("{ID}.db-shm")).exists(),
                "an old shm never sits next to a new db"
            );
            assert!(!target_data.join("brain").join(ID).exists(), "the old brain is not mixed into the new copy");
            let kept = target_data.join("paddock-transfer").join(format!("{ID}.replaced"));
            assert_eq!(std::fs::read_to_string(kept.join(format!("{ID}.db"))).unwrap(), "db:target-old");
            assert_eq!(std::fs::read_to_string(kept.join("brain").join("old.md")).unwrap(), "old-brain");
            // 원본이 더 새로워져 다시 교체하면 보관본은 방금 바뀐 사본 하나뿐이다.
            accounts.conversation(&accounts.source, ID, "source-2", 100);
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:source-2");
            assert_eq!(std::fs::read_to_string(kept.join(format!("{ID}.db"))).unwrap(), "db:source-1");
            assert!(!kept.join("brain").exists(), "the first generation is gone");
            assert_eq!(std::fs::read_dir(target_data.join("paddock-transfer")).unwrap().count(), 1);
        }

        #[test]
        fn test_c_agy_5_an_equal_copy_is_skipped_and_a_newer_target_refuses_and_stays_unchanged() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            // 같은 수정 시각: 복사 없이 끝난다(대상의 내용은 그대로).
            accounts.conversation(&accounts.target, ID, "target-same-age", 500);
            set_same_time(&accounts.db(&accounts.source, ID), &accounts.db(&accounts.target, ID));
            let same_before = tree(&accounts.target);
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(tree(&accounts.target), same_before, "nothing is copied over an equal copy");
            // 대상이 더 새로움: 거부하고 대상·원본 모두 그대로.
            accounts.conversation(&accounts.target, ID, "target-newer", 10);
            let (source_before, target_before) = (tree(&accounts.source), tree(&accounts.target));
            for mode in ["check", "copy"] {
                assert_eq!(accounts.run(mode, ID), AgyTransfer::EXIT_TARGET_NEWER, "{mode}");
            }
            assert_eq!((tree(&accounts.source), tree(&accounts.target)), (source_before, target_before));
            // 대상의 wal이 db보다 새로워도 더 새로운 쪽으로 본다.
            accounts.conversation(&accounts.target, ID, "target-old-db", 900);
            let wal = accounts.data(&accounts.target).join("conversations").join(format!("{ID}.db-wal"));
            std::fs::write(&wal, "w").unwrap();
            set_time(&wal, 5);
            assert_eq!(accounts.run("copy", ID), AgyTransfer::EXIT_TARGET_NEWER);
        }

        #[test]
        fn test_c_agy_5_a_conversation_the_target_has_open_is_refused_and_an_original_still_in_use_is_left_alone() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            // 대상의 agy가 이 대화의 잠금을 쥐고 있으면 거부한다. 낡은 잠금 파일만 있으면 괜찮다.
            let target_lock = accounts.data(&accounts.target).join("presence").join(format!("{ID}.lock"));
            std::fs::write(&target_lock, "").unwrap();
            assert_eq!(accounts.run("check", ID), 0, "a stale lock file is not an open conversation");
            let mut holder = hold_lock(&target_lock);
            let (source_before, target_before) = (tree(&accounts.source), tree(&accounts.target));
            for mode in ["check", "copy"] {
                assert_eq!(accounts.run(mode, ID), AgyTransfer::EXIT_TARGET_OPEN, "{mode}");
            }
            assert_eq!((tree(&accounts.source), tree(&accounts.target)), (source_before, target_before));
            let _ = holder.kill();
            let _ = holder.wait();
            // 원본의 잠금이 3초 안에 풀리지 않으면(아직 쓰는 프로세스가 있다) 복사하지 않는다. 점검은 통과한다.
            let source_lock = accounts.data(&accounts.source).join("presence").join(format!("{ID}.lock"));
            let mut busy = hold_lock(&source_lock);
            let (source_before, target_before) = (tree(&accounts.source), tree(&accounts.target));
            assert_eq!(accounts.run("check", ID), 0);
            let started = std::time::Instant::now();
            assert_eq!(accounts.run("copy", ID), AgyTransfer::EXIT_SOURCE_BUSY);
            assert!(started.elapsed() >= Duration::from_secs(2), "it retries for about three seconds");
            assert_eq!((tree(&accounts.source), tree(&accounts.target)), (source_before, target_before));
            let _ = busy.kill();
            let _ = busy.wait();
            assert_eq!(accounts.run("copy", ID), 0, "copying works once the original is free");
        }

        #[test]
        fn test_c_agy_5_a_link_anywhere_on_the_conversation_path_is_refused() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            let source_data = accounts.data(&accounts.source);
            let target_data = accounts.data(&accounts.target);
            let elsewhere = accounts.root.path().join("elsewhere");
            std::fs::create_dir_all(&elsewhere).unwrap();
            let expect_refused = |accounts: &Accounts, case: &str| {
                let (source_before, target_before) = (tree(&accounts.source), tree(&accounts.target));
                for mode in ["check", "copy"] {
                    assert_eq!(accounts.run(mode, ID), AgyTransfer::EXIT_REDIRECTED, "{case} {mode}");
                }
                assert_eq!((tree(&accounts.source), tree(&accounts.target)), (source_before, target_before), "{case}");
            };
            // 원본 .db가 링크.
            let db = accounts.db(&accounts.source, ID);
            std::fs::rename(&db, elsewhere.join("real.db")).unwrap();
            symlink(elsewhere.join("real.db"), &db).unwrap();
            expect_refused(&accounts, "source db");
            std::fs::remove_file(&db).unwrap();
            std::fs::rename(elsewhere.join("real.db"), &db).unwrap();
            // 원본 conversations 폴더가 링크.
            let conversations = source_data.join("conversations");
            std::fs::rename(&conversations, elsewhere.join("conversations")).unwrap();
            symlink(elsewhere.join("conversations"), &conversations).unwrap();
            expect_refused(&accounts, "source conversations");
            std::fs::remove_file(&conversations).unwrap();
            std::fs::rename(elsewhere.join("conversations"), &conversations).unwrap();
            // 대상의 brain/<ID>가 링크.
            symlink(&elsewhere, target_data.join("brain").join(ID)).unwrap();
            expect_refused(&accounts, "target brain");
            std::fs::remove_file(target_data.join("brain").join(ID)).unwrap();
            // 원본의 brain/<ID>가 폴더가 아닌 파일.
            std::fs::write(source_data.join("brain").join(ID), "not a folder").unwrap();
            expect_refused(&accounts, "source brain is a file");
            std::fs::remove_file(source_data.join("brain").join(ID)).unwrap();
            assert_eq!(accounts.run("copy", ID), 0, "the same setup without links works");
        }

        #[test]
        fn test_c_agy_5_a_script_killed_mid_copy_leaves_the_original_whole_and_a_rerun_finishes() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            let brain = accounts.data(&accounts.source).join("brain").join(ID);
            std::fs::create_dir_all(&brain).unwrap();
            std::fs::write(brain.join("a.md"), "a").unwrap();
            // 가짜 cp: 폴더를 복사하는 `-a`에서 멈춘다(그 앞의 db 복사는 끝나 있다).
            let fake = accounts.root.path().join("fake-bin");
            std::fs::create_dir_all(&fake).unwrap();
            let stuck_pid = accounts.root.path().join("stuck-cp.pid");
            std::fs::write(
                fake.join("cp"),
                format!(
                    "#!/bin/sh\ncase \"$1\" in -a) echo $$ > '{}'; exec sleep 30;; esac\nexec /bin/cp \"$@\"\n",
                    stuck_pid.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(fake.join("cp"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let before = tree(&accounts.source);
            let killed = accounts.command("copy", ID, Some(&fake));
            let mut running = Command::new("timeout")
                .args(["--signal=KILL", "2"])
                .arg("sh")
                .args(killed.get_args())
                .envs(killed.get_envs().filter_map(|(name, value)| value.map(|value| (name, value))))
                .spawn()
                .unwrap();
            let _ = running.wait();
            // 멈춰 있는 가짜 cp만 끝낸다(다른 프로세스는 건드리지 않는다).
            let stuck: String = std::fs::read_to_string(&stuck_pid).unwrap();
            let _ = Command::new("kill").arg(stuck.trim()).status();
            assert_eq!(tree(&accounts.source), before, "the original is untouched by a killed copy");
            assert!(!accounts.db(&accounts.target, ID).exists(), "no half copy sits in conversations");
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:source");
            assert_eq!(
                std::fs::read_to_string(accounts.data(&accounts.target).join("brain").join(ID).join("a.md")).unwrap(),
                "a"
            );
            assert_eq!(tree(&accounts.source), before);
            assert!(tree(&accounts.data(&accounts.target).join("paddock-transfer")).is_empty());
        }

        #[test]
        fn test_c_agy_5_a_replacement_marker_left_behind_discards_the_half_copy_and_keeps_the_archive() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            let target_data = accounts.data(&accounts.target);
            let transfer = target_data.join("paddock-transfer");
            let kept = transfer.join(format!("{ID}.replaced"));
            std::fs::create_dir_all(&kept).unwrap();
            std::fs::write(kept.join(format!("{ID}.db")), "db:archived-old").unwrap();
            // 교체 도중 끊긴 상태: 표지가 남아 있고 대상에는 방금 옮긴 일부와 더 새로운 척하는 파일이 있다.
            std::fs::write(transfer.join(format!("{ID}.replacing")), "").unwrap();
            // db는 마지막에 옮기므로 db가 없는 표지 상태는 미완성이다(wal과 brain만 있다).
            let half_wal = target_data.join("conversations").join(format!("{ID}.db-wal"));
            std::fs::write(&half_wal, "half-wal").unwrap();
            set_time(&half_wal, 1);
            std::fs::create_dir_all(target_data.join("brain").join(ID)).unwrap();
            std::fs::write(target_data.join("brain").join(ID).join("half.md"), "half").unwrap();
            assert_eq!(accounts.run("check", ID), 0, "a marked copy without its db never counts as a newer target");
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:source");
            assert!(!target_data.join("brain").join(ID).exists());
            assert_eq!(
                std::fs::read_to_string(kept.join(format!("{ID}.db"))).unwrap(),
                "db:archived-old",
                "the archive stays"
            );
            assert!(!transfer.join(format!("{ID}.replacing")).exists());
        }

        #[test]
        fn test_c_agy_5_a_copy_during_which_the_original_changes_is_not_installed() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            let brain = accounts.data(&accounts.source).join("brain").join(ID);
            std::fs::create_dir_all(&brain).unwrap();
            let fake = accounts.root.path().join("fake-bin");
            std::fs::create_dir_all(&fake).unwrap();
            let db = accounts.db(&accounts.source, ID);
            // 가짜 cp: 복사를 마친 뒤 원본에 한 줄을 더한다.
            std::fs::write(
                fake.join("cp"),
                format!("#!/bin/sh\n/bin/cp \"$@\"\ncase \"$1\" in -a) echo more >> '{}';; esac\n", db.display()),
            )
            .unwrap();
            std::fs::set_permissions(fake.join("cp"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let status = accounts.command("copy", ID, Some(&fake)).status().unwrap().code();
            assert_eq!(status, Some(17));
            assert!(!accounts.db(&accounts.target, ID).exists());
            assert!(
                tree(&accounts.data(&accounts.target).join("paddock-transfer")).is_empty(),
                "the half copy is cleaned up"
            );
        }

        #[test]
        fn test_c_agy_5_too_little_free_space_bad_arguments_and_one_folder_for_both_sides_are_refused() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            // 가짜 df: 빈 공간이 0이다.
            let fake = accounts.root.path().join("fake-bin");
            std::fs::create_dir_all(&fake).unwrap();
            std::fs::write(
                fake.join("df"),
                "#!/bin/sh\nprintf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\nfake 100 100 0 100%% /\\n'\n",
            )
            .unwrap();
            std::fs::set_permissions(fake.join("df"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let before = (tree(&accounts.source), tree(&accounts.target));
            for mode in ["check", "copy"] {
                assert_eq!(accounts.command(mode, ID, Some(&fake)).status().unwrap().code(), Some(15), "{mode}");
            }
            assert_eq!((tree(&accounts.source), tree(&accounts.target)), before);
            // 대화 ID 모양이 아니거나 폴더가 상대 경로이거나 두 폴더가 같으면 인자 오류다.
            for bad in
                ["../../etc", "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a1g", "", "0b9f2f77-6a1e-4a4c-9d33-2f7a5d1c1a10/x"]
            {
                assert_eq!(accounts.run("copy", bad), 2, "{bad:?}");
            }
            let same = Command::new("sh")
                .args(["-c", TRANSFER_SCRIPT, "paddock-transfer", "copy"])
                .arg(&accounts.source)
                .arg(&accounts.source)
                .arg(ID)
                .status()
                .unwrap();
            assert_eq!(same.code(), Some(2));
            let relative = Command::new("sh")
                .args(["-c", TRANSFER_SCRIPT, "paddock-transfer", "copy", "relative", "/abs"])
                .arg(ID)
                .status()
                .unwrap();
            assert_eq!(relative.code(), Some(2));
            let unknown_mode = Command::new("sh")
                .args(["-c", TRANSFER_SCRIPT, "paddock-transfer", "move"])
                .arg(&accounts.source)
                .arg(&accounts.target)
                .arg(ID)
                .status()
                .unwrap();
            assert_eq!(unknown_mode.code(), Some(2));
        }

        #[test]
        fn test_c_agy_5_the_login_tokens_are_never_copied_or_changed_and_the_script_only_checks_that_one_exists() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            let token_of = |side: &Path| std::fs::read(accounts.data(side).join("antigravity-oauth-token")).unwrap();
            let (source_token, target_token) = (token_of(&accounts.source), token_of(&accounts.target));
            let target_settings = std::fs::read(accounts.data(&accounts.target).join("settings.json")).unwrap();
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!((token_of(&accounts.source), token_of(&accounts.target)), (source_token, target_token));
            assert_eq!(std::fs::read(accounts.data(&accounts.target).join("settings.json")).unwrap(), target_settings);
            // 스크립트 글자: 로그인 정보 파일은 `[ -f … ]` 한 줄에서만 나오고, 색인·캐시·설정·잠금 파일을 만드는 쪽에는 이름이 없다.
            let mentions: Vec<&str> =
                TRANSFER_SCRIPT.lines().filter(|line| line.contains("oauth") || line.contains("token")).collect();
            assert_eq!(mentions, ["[ -f \"$T/antigravity-oauth-token\" ] || exit 12"]);
            for name in ["settings", "cache", "summaries", "installation", "implicit", "cli.log", "crashes"] {
                assert!(!TRANSFER_SCRIPT.contains(name), "{name}");
            }
            // 삭제 명령은 옮김 폴더의 대화별 이름(`paddock-transfer/<ID>.*`)만 가리킨다.
            // 지우기는 `discard` 한 곳(chmod -R 포함)이 하고, 호출하는 곳은 이 이름들만 넘긴다.
            assert_eq!(TRANSFER_SCRIPT.matches("chmod -R").count(), 1);
            let allowed = ["\"$I\"", "\"$X\"", "\"$R\"", "\"$P\"", "\"$M\""];
            for line in TRANSFER_SCRIPT.lines().filter(|line| line.contains("discard \"")) {
                for call in line.split(';').filter(|part| part.trim_start().starts_with("discard ")) {
                    let argument = call.trim_start().trim_start_matches("discard ").trim();
                    assert!(allowed.contains(&argument), "{line}");
                }
            }
            for line in TRANSFER_SCRIPT.lines().filter(|line| line.contains("rm ") && !line.starts_with("discard() {"))
            {
                for call in line.split(';').filter(|part| part.trim_start().starts_with("rm ") || part.contains(" rm "))
                {
                    let argument = call.split_whitespace().last().unwrap_or("");
                    assert!(allowed.contains(&argument), "{line}");
                }
            }
        }

        #[test]
        fn test_c_agy_5_the_transfer_command_runs_in_place_or_through_wsl_with_a_timeout_and_never_in_a_shell_string() {
            let input = |distribution: Option<&'static str>, mode: TransferMode| TransferInput {
                mode,
                source_folder: Some("/home/me/it's here"),
                target_folder: "/acc dir",
                session_id: ID,
                wsl_distribution: distribution,
            };
            let local = transfer_command(&input(None, TransferMode::Check));
            assert_eq!(local.program, "sh");
            assert_eq!(&local.args[..3], ["-c", TRANSFER_SCRIPT, "paddock-transfer"]);
            assert_eq!(&local.args[3..], ["check", "/home/me/it's here", "/acc dir", ID]);
            assert!(local.own_process_group && local.env_set.is_empty());
            let wsl = transfer_command(&input(Some("Ubuntu"), TransferMode::Copy));
            assert_eq!(wsl.program, "wsl.exe");
            assert_eq!(
                &wsl.args[..8],
                ["--distribution", "Ubuntu", "--exec", "timeout", "--signal=TERM", "--kill-after=5s", "120s", "sh"]
            );
            assert_eq!(&wsl.args[8..11], ["-c", TRANSFER_SCRIPT, "paddock-transfer"]);
            assert_eq!(&wsl.args[11..], ["copy", "/home/me/it's here", "/acc dir", ID]);
            assert!(!wsl.own_process_group);
            // 기본 배포판은 이름을 주지 않고, 원본 폴더를 모르면 빈 글자(스크립트가 홈의 .gemini를 쓴다).
            let default =
                transfer_command(&TransferInput { source_folder: None, ..input(Some(""), TransferMode::Check) });
            assert_eq!(&default.args[..2], ["--exec", "timeout"]);
            assert_eq!(default.args[default.args.len() - 3], "", "an empty source folder means the default folder");
            assert_eq!(default.args[default.args.len() - 4], "check");
            assert!(default.args.contains(&"30s".to_string()));
        }

        #[test]
        fn test_c_agy_5_exit_codes_become_the_planned_sentences() {
            let message = |code: i32| AgyTransfer::check_message(code, "MISSING", "REDIRECTED");
            assert_eq!(message(0), None);
            assert_eq!(message(AgyTransfer::EXIT_MISSING).as_deref(), Some("MISSING"));
            assert_eq!(message(AgyTransfer::EXIT_REDIRECTED).as_deref(), Some("REDIRECTED"));
            assert_eq!(
                message(AgyTransfer::EXIT_TARGET_OPEN).as_deref(),
                Some(
                    "The selected account already has this conversation open in another terminal. Close it there first; this terminal has not been changed."
                )
            );
            assert_eq!(
                message(AgyTransfer::EXIT_TARGET_NEWER).as_deref(),
                Some(
                    "The selected account has a newer copy of this conversation. Nothing was copied and this terminal has not been changed."
                )
            );
            assert_eq!(
                message(AgyTransfer::EXIT_NOT_SIGNED_IN).as_deref(),
                Some(
                    "Sign in to the selected account first: open it in a new terminal, sign in, then try again. This terminal has not been changed."
                )
            );
            assert_eq!(
                message(AgyTransfer::EXIT_NO_SPACE).as_deref(),
                Some("Not enough free disk space to copy this conversation. This terminal has not been changed.")
            );
            // 인자 오류(2)·시간 초과(124)·알 수 없는 코드는 점검 실패 한 문장이다.
            for other in [2, 18, 124, 137, -1] {
                assert_eq!(message(other).as_deref(), Some(AgyTransfer::NOT_CHECKED), "{other}");
            }
            assert_eq!(AgyTransfer::copy_message(0, ID), None);
            assert_eq!(
                AgyTransfer::copy_message(AgyTransfer::EXIT_SOURCE_BUSY, ID),
                Some(format!(
                    "Antigravity stopped, but the conversation is still in use. Nothing was copied. Run agy --conversation {ID} to continue here."
                ))
            );
            for other in [17, 2, 124, 13, -1] {
                assert_eq!(
                    AgyTransfer::copy_message(other, ID),
                    Some(format!(
                        "The conversation could not be copied; the original is unchanged. Run agy --conversation {ID} to continue here."
                    )),
                    "{other}"
                );
            }
            assert_eq!(AgyTransfer::progress("Work"), "Copying the conversation to Work\u{2026}");
            // 스크립트가 내는 종료 코드는 모두 상수와 짝이 맞는다.
            for code in [10, 11, 12, 13, 14, 15, 16, 17] {
                assert!(
                    TRANSFER_SCRIPT.contains(&format!("exit {code}"))
                        || code == 17 && TRANSFER_SCRIPT.contains("exit 17"),
                    "{code}"
                );
            }
        }

        /// 대상에 옛 사본(db·wal·shm·brain)을 둔다. 수정 시각은 원본보다 오래됐다.
        fn put_old_target(accounts: &Accounts) {
            let data = accounts.data(&accounts.target);
            accounts.conversation(&accounts.target, ID, "target-old", 900);
            let wal = data.join("conversations").join(format!("{ID}.db-wal"));
            std::fs::write(&wal, "wal:old").unwrap();
            set_time(&wal, 900);
            std::fs::write(data.join("conversations").join(format!("{ID}.db-shm")), "shm:old").unwrap();
            std::fs::create_dir_all(data.join("brain").join(ID)).unwrap();
            std::fs::write(data.join("brain").join(ID).join("old.md"), "old-brain").unwrap();
        }

        /// 원본에 새 대화(db·wal·brain)를 둔다.
        fn put_new_source(accounts: &Accounts) {
            let data = accounts.data(&accounts.source);
            accounts.conversation(&accounts.source, ID, "source", 500);
            let wal = data.join("conversations").join(format!("{ID}.db-wal"));
            std::fs::write(&wal, "wal:new").unwrap();
            set_time(&wal, 400);
            std::fs::create_dir_all(data.join("brain").join(ID)).unwrap();
            std::fs::write(data.join("brain").join(ID).join("new.md"), "new-brain").unwrap();
        }

        /// 대상의 옛 사본이 온전히 어딘가에 있다: 대상 제자리, 보관 중(.replaced.tmp), 보관(.replaced) 중 한 곳이다.
        fn old_copy_exists(accounts: &Accounts) -> bool {
            let data = accounts.data(&accounts.target);
            let transfer = data.join("paddock-transfer");
            let places = [
                (data.join("conversations"), data.join("brain").join(ID)),
                (transfer.join(format!("{ID}.replaced")), transfer.join(format!("{ID}.replaced")).join("brain")),
                (
                    transfer.join(format!("{ID}.replaced.tmp")),
                    transfer.join(format!("{ID}.replaced.tmp")).join("brain"),
                ),
            ];
            let has = |path: PathBuf, content: &str| std::fs::read_to_string(path).is_ok_and(|text| text == content);
            [
                places.iter().any(|(folder, _)| has(folder.join(format!("{ID}.db")), "db:target-old")),
                places.iter().any(|(folder, _)| has(folder.join(format!("{ID}.db-wal")), "wal:old")),
                places.iter().any(|(_, brain)| has(brain.join("old.md"), "old-brain")),
            ]
            .iter()
            .all(|found| *found)
        }

        /// 가짜 mv·rm: 계획에 따라 mv를 N번째 호출 전(before)·후(after)에 스크립트를 강제로 끊거나, N번째 mv를 실패(fail)시킨다.
        /// `rmR`는 보관 폴더(.replaced)를 지운 직후 끊는다. 계획과 호출 횟수는 PLAN_DIR 안의 파일에 둔다.
        fn chaos_tools(
            accounts: &Accounts,
            plan: &str,
        ) -> (PathBuf, PathBuf) {
            let bin = accounts.root.path().join("chaos-bin");
            let plan_dir = accounts.root.path().join("chaos-plan");
            std::fs::create_dir_all(&bin).unwrap();
            std::fs::create_dir_all(&plan_dir).unwrap();
            std::fs::write(plan_dir.join("plan"), plan).unwrap();
            std::fs::write(plan_dir.join("count"), "0").unwrap();
            let mv = "#!/bin/sh\nn=$(cat \"$PLAN_DIR/count\"); n=$((n + 1)); echo $n > \"$PLAN_DIR/count\"\nplan=$(cat \"$PLAN_DIR/plan\")\ncase $plan in\n  before:$n) kill -KILL $PPID; exit 1;;\n  fail:$n) exit 1;;\nesac\n/bin/mv \"$@\" || exit $?\ncase $plan in after:$n) kill -KILL $PPID;; esac\nexit 0\n";
            let rm = "#!/bin/sh\n/bin/rm \"$@\"; rc=$?\nplan=$(cat \"$PLAN_DIR/plan\")\nif [ \"$plan\" = rmR ]; then for a in \"$@\"; do case $a in *.replaced) kill -KILL $PPID; exit 1;; esac; done; fi\nexit $rc\n";
            for (name, text) in [("mv", mv), ("rm", rm)] {
                std::fs::write(bin.join(name), text).unwrap();
                std::fs::set_permissions(bin.join(name), std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            (bin, plan_dir)
        }

        fn run_with_chaos(
            accounts: &Accounts,
            plan: &str,
        ) -> Option<i32> {
            let (bin, plan_dir) = chaos_tools(accounts, plan);
            accounts.command("copy", ID, Some(&bin)).env("PLAN_DIR", plan_dir).status().unwrap().code()
        }

        fn transfer_leftovers(accounts: &Accounts) -> Vec<String> {
            let transfer = accounts.data(&accounts.target).join("paddock-transfer");
            let mut names: Vec<String> = std::fs::read_dir(&transfer)
                .map(|entries| {
                    entries.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect()
                })
                .unwrap_or_default();
            names.retain(|name| !name.ends_with(".replaced"));
            names
        }

        #[test]
        fn test_c_agy_5_a_copy_cut_or_failed_at_any_step_keeps_the_targets_old_copy_and_a_rerun_finishes() {
            let mut plans: Vec<String> = vec!["rmR".to_string()];
            for n in 1..=10 {
                plans.extend([format!("before:{n}"), format!("after:{n}"), format!("fail:{n}")]);
            }
            for plan in plans {
                let accounts = Accounts::new();
                put_old_target(&accounts);
                put_new_source(&accounts);
                if plan == "rmR" {
                    let older = accounts.data(&accounts.target).join("paddock-transfer").join(format!("{ID}.replaced"));
                    std::fs::create_dir_all(&older).unwrap();
                    std::fs::write(older.join(format!("{ID}.db")), "db:older-generation").unwrap();
                }
                let source_before = tree(&accounts.source);
                let code = run_with_chaos(&accounts, &plan);
                if plan.starts_with("fail:") && code.is_some_and(|code| code != 0) {
                    assert_eq!(code, Some(17), "{plan}");
                }
                // (a) 원본은 그대로이고 (b) 대상의 옛 사본은 제자리·보관 중·보관 중 한 곳에 온전히 있다.
                assert_eq!(tree(&accounts.source), source_before, "{plan}: the original changed");
                assert!(old_copy_exists(&accounts), "{plan}: the old copy of the target was lost (exit {code:?})");
                // (c) 다시 실행하면 끝나고, 옛 사본은 보관본에 있으며 남은 임시 폴더·표지가 없다.
                assert_eq!(accounts.run("copy", ID), 0, "{plan}: rerun");
                assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:source", "{plan}");
                let target_data = accounts.data(&accounts.target);
                assert_eq!(
                    std::fs::read_to_string(target_data.join("brain").join(ID).join("new.md")).unwrap(),
                    "new-brain",
                    "{plan}"
                );
                assert!(old_copy_exists(&accounts), "{plan}: the old copy is not kept after the rerun");
                assert_eq!(tree(&accounts.source), source_before, "{plan}: rerun changed the original");
                assert_eq!(transfer_leftovers(&accounts), Vec::<String>::new(), "{plan}");
            }
        }

        #[test]
        fn test_c_agy_5_a_marker_with_the_db_in_place_is_a_finished_copy_and_a_newer_target_is_kept() {
            let accounts = Accounts::new();
            put_new_source(&accounts);
            let target_data = accounts.data(&accounts.target);
            let transfer = target_data.join("paddock-transfer");
            std::fs::create_dir_all(&transfer).unwrap();
            let marker = transfer.join(format!("{ID}.replacing"));
            std::fs::write(&marker, "").unwrap();
            // 표지가 남았지만 db가 제자리에 있으면 사본은 완성된 것이다: 더 새로운 대상은 14로 거부하고 내용을 그대로 둔다.
            accounts.conversation(&accounts.target, ID, "target-newer", 10);
            std::fs::create_dir_all(target_data.join("brain").join(ID)).unwrap();
            std::fs::write(target_data.join("brain").join(ID).join("keep.md"), "keep").unwrap();
            let before = tree(&accounts.target);
            assert_eq!(accounts.run("check", ID), AgyTransfer::EXIT_TARGET_NEWER);
            assert_eq!(tree(&accounts.target), before, "check writes nothing");
            assert_eq!(accounts.run("copy", ID), AgyTransfer::EXIT_TARGET_NEWER);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:target-newer");
            assert_eq!(std::fs::read_to_string(target_data.join("brain").join(ID).join("keep.md")).unwrap(), "keep");
            assert!(!marker.exists(), "the finished copy only loses its marker");
            // 같은 수정 시각이면 복사 없이 끝난다.
            accounts.conversation(&accounts.target, ID, "target-same", 500);
            set_same_time(&accounts.db(&accounts.source, ID), &accounts.db(&accounts.target, ID));
            let wal = target_data.join("conversations").join(format!("{ID}.db-wal"));
            std::fs::write(&wal, "wal:new").unwrap();
            let source_wal = accounts.data(&accounts.source).join("conversations").join(format!("{ID}.db-wal"));
            set_same_time(&source_wal, &wal);
            std::fs::write(&marker, "").unwrap();
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:target-same");
            assert!(!marker.exists());
        }

        #[test]
        fn test_c_agy_5_files_left_in_the_archive_staging_folder_are_put_back_and_never_overwritten() {
            let accounts = Accounts::new();
            put_new_source(&accounts);
            let target_data = accounts.data(&accounts.target);
            let staging = target_data.join("paddock-transfer").join(format!("{ID}.replaced.tmp"));
            std::fs::create_dir_all(staging.join("brain")).unwrap();
            let staged_db = staging.join(format!("{ID}.db"));
            std::fs::write(&staged_db, "db:target-newer").unwrap();
            set_time(&staged_db, 10);
            std::fs::write(staging.join("brain").join("keep.md"), "keep").unwrap();
            // 점검은 아무것도 옮기지 않지만 보관 중인 파일의 시각까지 보고 더 새로운 대상으로 거부한다.
            let before = (tree(&accounts.source), tree(&accounts.target));
            assert_eq!(accounts.run("check", ID), AgyTransfer::EXIT_TARGET_NEWER);
            assert_eq!((tree(&accounts.source), tree(&accounts.target)), before);
            // 복사는 먼저 제자리로 되돌린 뒤 같은 판정을 한다.
            assert_eq!(accounts.run("copy", ID), AgyTransfer::EXIT_TARGET_NEWER);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:target-newer");
            assert_eq!(std::fs::read_to_string(target_data.join("brain").join(ID).join("keep.md")).unwrap(), "keep");
            assert!(!staging.exists());
            // 제자리에 같은 이름이 이미 있으면 덮지 않고 17로 끝낸다(양쪽 모두 그대로).
            std::fs::create_dir_all(&staging).unwrap();
            std::fs::write(staging.join(format!("{ID}.db")), "db:staged").unwrap();
            let before = tree(&accounts.target);
            assert_eq!(accounts.run("copy", ID), 17);
            assert_eq!(tree(&accounts.target), before);
        }

        #[test]
        fn test_c_agy_5_unwritable_folders_inside_a_copy_do_not_block_cleanup_and_links_are_not_followed() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source-1", 500);
            let brain = accounts.data(&accounts.source).join("brain").join(ID);
            std::fs::create_dir_all(brain.join("locked")).unwrap();
            std::fs::write(brain.join("locked").join("a.md"), "a").unwrap();
            std::fs::set_permissions(brain.join("locked"), std::fs::Permissions::from_mode(0o555)).unwrap();
            // 복사 폴더 밖의 폴더를 가리키는 링크: 정리가 따라가 권한을 바꾸면 안 된다.
            let outside = accounts.root.path().join("outside");
            std::fs::create_dir_all(&outside).unwrap();
            std::fs::write(outside.join("o.md"), "o").unwrap();
            std::fs::set_permissions(&outside, std::fs::Permissions::from_mode(0o500)).unwrap();
            symlink(&outside, brain.join("link-out")).unwrap();
            let source_before = tree(&accounts.source);
            assert_eq!(accounts.run("copy", ID), 0);
            // 보관 중 mv가 실패하면 만들던 복사본(쓰기 권한 없는 폴더 포함)을 지우고 17로 끝난다.
            accounts.conversation(&accounts.source, ID, "source-2", 100);
            let code = run_with_chaos(&accounts, "fail:1");
            assert_eq!(code, Some(17));
            assert!(transfer_leftovers(&accounts).is_empty(), "{:?}", transfer_leftovers(&accounts));
            // 다음 복사는 옛 보관본·옛 사본의 쓰기 권한 없는 폴더도 치우고 끝난다.
            assert_eq!(accounts.run("copy", ID), 0);
            accounts.conversation(&accounts.source, ID, "source-3", 50);
            assert_eq!(accounts.run("copy", ID), 0);
            assert_eq!(std::fs::read_to_string(accounts.db(&accounts.target, ID)).unwrap(), "db:source-3");
            assert_eq!(
                std::fs::metadata(&outside).unwrap().permissions().mode() & 0o777,
                0o500,
                "the link was followed"
            );
            assert_eq!(std::fs::read_to_string(outside.join("o.md")).unwrap(), "o");
            assert_ne!(tree(&accounts.source), source_before);
            let _ = Command::new("chmod").args(["-R", "u+rwX"]).arg(accounts.root.path()).status();
        }

        #[test]
        fn test_c_agy_5_both_locks_are_held_until_the_copy_ends_and_no_child_inherits_them() {
            let accounts = Accounts::new();
            accounts.conversation(&accounts.source, ID, "source", 500);
            let source_lock = accounts.data(&accounts.source).join("presence").join(format!("{ID}.lock"));
            let target_lock = accounts.data(&accounts.target).join("presence").join(format!("{ID}.lock"));
            std::fs::write(&source_lock, "").unwrap();
            std::fs::write(&target_lock, "").unwrap();
            let fake = accounts.root.path().join("fake-bin");
            std::fs::create_dir_all(&fake).unwrap();
            let log = accounts.root.path().join("cp.log");
            // 가짜 cp: 자기 열린 파일 목록과, 두 잠금을 지금 얻을 수 있는지 기록한 뒤 진짜 cp를 실행한다.
            std::fs::write(
                fake.join("cp"),
                format!(
                    "#!/bin/sh\nls -l /proc/$$/fd >> '{log}'\nflock -n '{target}' true; echo \"target-free=$?\" >> '{log}'\nflock -n '{source}' true; echo \"source-free=$?\" >> '{log}'\nexec /bin/cp \"$@\"\n",
                    log = log.display(),
                    target = target_lock.display(),
                    source = source_lock.display()
                ),
            )
            .unwrap();
            std::fs::set_permissions(fake.join("cp"), std::fs::Permissions::from_mode(0o755)).unwrap();
            let status = accounts.command("copy", ID, Some(&fake)).status().unwrap().code();
            assert_eq!(status, Some(0));
            let recorded = std::fs::read_to_string(&log).unwrap();
            assert!(recorded.contains("target-free=1"), "the target lock was not held during the copy: {recorded}");
            assert!(recorded.contains("source-free=1"), "the source lock was not held during the copy: {recorded}");
            assert!(!recorded.contains("presence"), "a lock file descriptor leaked into a child: {recorded}");
            // 끝나면 두 잠금은 풀린다. 없던 대상 잠금 파일은 만들지 않는다.
            for lock in [&source_lock, &target_lock] {
                assert_eq!(Command::new("flock").args(["-n"]).arg(lock).arg("true").status().unwrap().code(), Some(0));
            }
            let other = Accounts::new();
            other.conversation(&other.source, ID, "source", 500);
            assert_eq!(other.run("copy", ID), 0);
            assert!(!other.data(&other.target).join("presence").join(format!("{ID}.lock")).exists());
        }
    }
}
