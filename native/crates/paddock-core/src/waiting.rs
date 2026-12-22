//! 사용자를 기다리는 터미널을 고르고, 거기 들렀다가 하던 자리로 돌아오는 규칙.
//!
//! 화면도 시계도 모른다. 상태 신호·안 본 표시·사용자 입력은 호출자가 넘기고, 시각은 모두 호출자가 정한 기준에서 잰 밀리초(`now`)다.
//! 기다림 기록(`Waiting`)은 어느 터미널이 무슨 이유로 언제부터 기다리는지, 들르기(`Visit`)는 어디서 출발해 지금 어디에 들렀는지를 갖는다.
use std::collections::{BTreeMap, BTreeSet};

use crate::agent_model::StatusState;

/// 들르기에 쓰는 시간(ms).
pub mod limit {
    /// 답했다고 본 뒤 출발한 자리로 돌아갈 때까지. 이 사이에 글자를 치면 돌아가지 않는다.
    pub const RETURN_DELAY_MS: u64 = 400;
}

/// 질문을 뜻하는 신호의 `kind` 값.
const QUESTION_KIND: &str = "question";

/// 터미널이 사용자를 기다리는 이유.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaitReason {
    /// 권한 허락.
    Permission,
    /// 선택지 질문.
    Question,
    /// 오류로 멈췄고 아직 안 봤다.
    Error,
    /// 일이 끝났거나(신호를 안 보내는 도구는 출력이 멎었거나) 아직 안 봤다.
    Finished,
}

/// 터미널에 들어간 사용자 입력의 종류. 답했는지와 복귀를 취소할지를 가른다.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    Enter,
    /// 숫자 한 글자.
    Digit,
    Escape,
    /// 이동 키: Tab과 화살표·Shift+Tab처럼 ESC로 시작하는 키. 선택지를 옮길 뿐이라 글자를 친 것으로 보지 않는다.
    Move,
    /// 그 밖의 글자·키·붙여넣기.
    Other,
}

impl InputKind {
    /// 터미널로 보내는 바이트의 종류. 사용자가 누른 키의 바이트만 넘긴다(터미널이 스스로 보내는 응답은 `Other`가 되어 복귀를 취소한다).
    ///
    /// Examples
    /// --------
    /// | 바이트                   | 결과     |
    /// |--------------------------|----------|
    /// | `\r`                     | `Enter`  |
    /// | `1`                      | `Digit`  |
    /// | `\x1b`                   | `Escape` |
    /// | `\t`·`\x1b[A`·`\x1b[Z`   | `Move`   |
    /// | `a`·`12`·`\x1ba`·`ls\r`  | `Other`  |
    pub fn of(data: &[u8]) -> Self {
        match data {
            b"\r" => Self::Enter,
            [digit] if digit.is_ascii_digit() => Self::Digit,
            b"\x1b" => Self::Escape,
            b"\t" => Self::Move,
            // 감싼 붙여넣기(`ESC [ 200 ~`)는 같은 머리를 써도 글이다. Alt+`[`·Alt+`O`는 두 바이트라 여기에 걸리지 않는다.
            [0x1b, b'[' | b'O', _, ..] if !data.starts_with(b"\x1b[200~") => Self::Move,
            _ => Self::Other,
        }
    }
}

/// 터미널이 지금 사용자를 기다리는 이유. 기다리지 않으면 None이다.
///
/// 기다리는 터미널 목록의 판정 기준이다. `blocked`는 이미 봤어도 답하기 전까지 기다리고, 오류·끝남은 안 본 표시(`unseen`)가
/// 있을 때만 기다린다. 에이전트가 아닌 터미널은 기다리지 않는다. `state`는 에이전트가 알린 상태이고 신호를 안 보내는 도구면 None이다.
///
/// Examples
/// --------
/// | 상태          | kind              | 안 봄  | 결과         |
/// |---------------|-------------------|--------|--------------|
/// | blocked       | `permission`·없음 | (무관) | `Permission` |
/// | blocked       | `question`        | (무관) | `Question`   |
/// | error         | -                 | 예     | `Error`      |
/// | done·idle·없음 | -                | 예     | `Finished`   |
/// | error·done    | -                 | 아니오 | None         |
/// | working       | -                 | (무관) | None         |
pub fn wait_reason(
    state: Option<StatusState>,
    kind: Option<&str>,
    unseen: bool,
    is_agent: bool,
) -> Option<WaitReason> {
    let reason = match state {
        Some(StatusState::Blocked) if kind == Some(QUESTION_KIND) => Some(WaitReason::Question),
        Some(StatusState::Blocked) => Some(WaitReason::Permission),
        Some(StatusState::Error) if unseen => Some(WaitReason::Error),
        Some(StatusState::Done | StatusState::Idle) | None if unseen => Some(WaitReason::Finished),
        _ => None,
    };
    reason.filter(|_| is_agent)
}

/// 터미널 하나의 마지막 신호와 기다림.
#[derive(Clone, Debug)]
struct Record {
    state: Option<StatusState>,
    kind: Option<String>,
    /// 기다리는 이유와 그 이유로 기다리기 시작한 시각.
    waiting: Option<(WaitReason, u64)>,
    /// 권한 요청에 답했다. 신호가 바뀌거나 새 알림이 올 때까지 기다림에서 뺀다.
    answered: bool,
    /// 마지막 Enter 뒤에 글자를 쳤다. 그 뒤의 숫자는 답이 아니라 쓰는 글의 일부다.
    is_typing: bool,
}

/// 터미널별 기다림 기록.
#[derive(Clone, Debug, Default)]
pub struct Waiting {
    records: BTreeMap<u32, Record>,
}

impl Waiting {
    /// 터미널 `id`의 지금 신호를 기록한다. 이유가 같으면 기다리기 시작한 때를 유지하고, 신호의 상태나 `kind`가 바뀌면 답한 표시를 지운다.
    ///
    /// 한계: 같은 상태·같은 `kind`의 새 권한 요청은 이 신호만으로는 앞 요청과 구분할 수 없다. 두 요청 사이의 `working`을
    /// 놓쳐도 다시 기다림이 되도록, 호출자는 새 알림이 오면 `note_alert`를 부른다.
    pub fn observe(
        &mut self,
        id: u32,
        state: Option<StatusState>,
        kind: Option<&str>,
        unseen: bool,
        is_agent: bool,
        now: u64,
    ) {
        let previous = self.records.get(&id);
        let is_same_signal =
            previous.is_some_and(|previous| previous.state == state && previous.kind.as_deref() == kind);
        let answered = is_same_signal && previous.is_some_and(|previous| previous.answered);
        let is_typing = is_same_signal && previous.is_some_and(|previous| previous.is_typing);
        let waiting = wait_reason(state, kind, unseen, is_agent).map(|reason| {
            let since = previous
                .and_then(|previous| previous.waiting)
                .filter(|(previous_reason, _)| *previous_reason == reason)
                .map_or(now, |(_, since)| since);
            (reason, since)
        });
        self.records.insert(id, Record { state, kind: kind.map(str::to_string), waiting, answered, is_typing });
    }

    /// 터미널 `id`에 들어간 사용자 입력. 권한 요청에 Enter를 보냈거나, 글자를 치던 중이 아닐 때 숫자를 보냈으면 답한 것으로 표시한다.
    /// 허락한 명령이 끝날 때까지 `blocked`가 남아, 표시가 없으면 이미 답한 터미널이 계속 기다리는 것으로 보이기 때문이다.
    pub fn note_input(
        &mut self,
        id: u32,
        input: InputKind,
    ) {
        if let Some(record) = self.records.get_mut(&id) {
            let is_answer = input == InputKind::Enter || (input == InputKind::Digit && !record.is_typing);
            if is_answer && matches!(record.waiting, Some((WaitReason::Permission, _))) {
                record.answered = true;
            }
            match input {
                InputKind::Enter => record.is_typing = false,
                InputKind::Other => record.is_typing = true,
                InputKind::Digit | InputKind::Escape | InputKind::Move => {}
            }
        }
    }

    /// 터미널 `id`에 사용자를 부르는 알림이 새로 왔다. 답한 표시를 지워 다시 기다림에 넣고, 이때부터 기다린 것으로 센다.
    /// 답하지 않은 터미널은 처음 기다리기 시작한 때를 그대로 둔다.
    pub fn note_alert(
        &mut self,
        id: u32,
        now: u64,
    ) {
        if let Some(record) = self.records.get_mut(&id)
            && record.answered
        {
            record.answered = false;
            record.is_typing = false;
            record.waiting = record.waiting.map(|(reason, _)| (reason, now));
        }
    }

    /// 닫힌 터미널을 잊는다.
    pub fn forget(
        &mut self,
        id: u32,
    ) {
        self.records.remove(&id);
    }

    /// 기다리는 터미널을 가야 할 순서로 돌려준다. 권한·질문·오류가 먼저이고 끝남이 그다음이며,
    /// 같은 무리에서는 오래 기다린 순, 시각도 같으면 번호 순이다.
    pub fn queue(&self) -> Vec<(u32, WaitReason)> {
        let mut entries: Vec<(bool, u64, u32, WaitReason)> = self
            .records
            .iter()
            .filter(|(_, record)| !record.answered)
            .filter_map(|(id, record)| {
                record.waiting.map(|(reason, since)| (reason == WaitReason::Finished, since, *id, reason))
            })
            .collect();
        entries.sort_by_key(|(is_finished, since, id, _)| (*is_finished, *since, *id));
        entries.into_iter().map(|(_, _, id, reason)| (id, reason)).collect()
    }

    /// 기다리는 터미널 수.
    pub fn n_waiting(&self) -> usize {
        self.queue().len()
    }
}

/// 화면을 옮겨야 할 곳. `H`는 출발한 자리(터미널이나 파일 탭)를 가리키는 호출자의 타입이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step<H> {
    /// 기다리는 터미널로 간다.
    Go(u32),
    /// 출발한 자리로 돌아간다.
    Back(H),
}

/// 지금 들른 터미널에 사용자가 마지막으로 한 일.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Draft {
    /// Enter도 글자도 없다.
    Untouched,
    /// Enter로 보냈다.
    Sent,
    /// 마지막 Enter 뒤에 글자를 쳤다. 쓰던 중에 화면이 바뀌지 않게, 숫자와 신호 변화는 답으로 보지 않는다.
    Typing,
}

/// 진행 중인 들르기 하나.
#[derive(Clone, Debug)]
struct Trip<H> {
    origin: H,
    /// 출발한 자리가 터미널이면 그 번호.
    origin_terminal: Option<u32>,
    /// 이번에 다시 가지 않을 터미널: 출발한 터미널과 이미 들른 터미널.
    visited: BTreeSet<u32>,
    current: u32,
    reason: WaitReason,
    /// 지금 터미널에서 마지막으로 본 신호 상태. 신호가 바뀐 때만 답으로 보려고 기억한다.
    state: Option<StatusState>,
    draft: Draft,
    return_at: Option<u64>,
}

impl<H> Trip<H> {
    /// 터미널 `id`에 새로 들른 상태로 바꾼다.
    fn enter(
        &mut self,
        id: u32,
        reason: WaitReason,
    ) {
        self.visited.insert(id);
        self.current = id;
        self.reason = reason;
        self.state = matches!(reason, WaitReason::Permission | WaitReason::Question).then_some(StatusState::Blocked);
        self.draft = Draft::Untouched;
        self.return_at = None;
    }
}

/// 기다리는 터미널에 들렀다가 출발한 자리로 돌아오는 진행 상태. 들르는 중이 아니면 비어 있다.
#[derive(Clone, Debug)]
pub struct Visit<H> {
    trip: Option<Trip<H>>,
}

impl<H> Default for Visit<H> {
    fn default() -> Self {
        Self { trip: None }
    }
}

impl<H: Clone + PartialEq> Visit<H> {
    /// 여는 동작(단축키·단추)을 했을 때 갈 곳. 갈 곳이 없고 들르는 중도 아니면 None이다.
    ///
    /// `origin`·`origin_terminal`은 지금 보는 자리이고 들르기를 새로 시작할 때만 쓴다. `queue`는 `Waiting::queue`의 결과다.
    ///
    /// Examples
    /// --------
    /// | 들르는 중 | 안 들른 기다림 | 결과           |
    /// |-----------|----------------|----------------|
    /// | 아니오    | 있음           | `Go`(첫 번째)  |
    /// | 아니오    | 없음           | None           |
    /// | 예        | 있음           | `Go`(다음 것)  |
    /// | 예        | 없음           | `Back`, 끝남  |
    pub fn open(
        &mut self,
        origin: H,
        origin_terminal: Option<u32>,
        queue: &[(u32, WaitReason)],
    ) -> Option<Step<H>> {
        let trip = self.trip.take();
        let skipped = |id: u32| match &trip {
            Some(trip) => trip.visited.contains(&id),
            None => origin_terminal == Some(id),
        };
        let next = queue.iter().copied().find(|(id, _)| !skipped(*id));
        match next {
            Some((id, reason)) => {
                let mut trip = trip.unwrap_or_else(|| Trip {
                    origin,
                    origin_terminal,
                    visited: origin_terminal.into_iter().collect(),
                    current: id,
                    reason,
                    state: None,
                    draft: Draft::Untouched,
                    return_at: None,
                });
                trip.enter(id, reason);
                self.trip = Some(trip);
                Some(Step::Go(id))
            }
            None => trip.map(|trip| Step::Back(trip.origin)),
        }
    }

    /// 터미널 `id`에 들어간 사용자 입력. 지금 들른 터미널의 입력만 본다.
    ///
    /// 마지막 Enter 뒤에 글자를 쳤으면 숫자와 신호 변화는 답이 아니고 Enter만 다시 답이 된다(신호 도구의 끝남·오류는
    /// Enter 뒤 `working` 확인이 그대로다). 돌아갈 시각을 기다리는 중에 친 글자·숫자·이동 키는 이번 복귀를 취소하고 들르기는 이어진다.
    /// 그 밖의 때의 이동 키는 아무것도 바꾸지 않는다.
    /// `reports_status`는 그 터미널의 도구가 상태 신호를 보내는지다. 보내는 도구의 끝남·오류는 Enter 뒤 `working`이 확인돼야
    /// 답이며, 이미 `working`이면 Enter가 바로 답이다.
    ///
    /// Examples
    /// --------
    /// | 들른 이유  | 답으로 보는 입력                                     |
    /// |------------|------------------------------------------------------|
    /// | 권한       | Enter, 글자를 치기 전의 숫자                         |
    /// | 질문       | `blocked`를 벗어난 뒤의 Enter(그 밖에는 `note_signal`) |
    /// | 끝남·오류  | Enter(신호 도구는 `working` 확인 필요)               |
    pub fn note_input(
        &mut self,
        id: u32,
        input: InputKind,
        reports_status: bool,
        now: u64,
    ) {
        if let Some(trip) = self.trip.as_mut().filter(|trip| trip.current == id) {
            // 권한·질문 창의 숫자는 선택지를 고르는 것이고, 끝남·오류에서는 다음 지시를 쓰기 시작한 것이다.
            let is_choice_list = matches!(trip.reason, WaitReason::Permission | WaitReason::Question);
            let is_typing = input == InputKind::Other
                || (input == InputKind::Move && trip.return_at.is_some())
                || (input == InputKind::Digit && (trip.return_at.is_some() || !is_choice_list));
            if is_typing {
                trip.draft = Draft::Typing;
                trip.return_at = None;
            } else {
                if input == InputKind::Enter {
                    trip.draft = Draft::Sent;
                }
                let answered = match trip.reason {
                    WaitReason::Permission => {
                        input == InputKind::Enter || (input == InputKind::Digit && trip.draft != Draft::Typing)
                    }
                    WaitReason::Question => input == InputKind::Enter && trip.state != Some(StatusState::Blocked),
                    WaitReason::Error | WaitReason::Finished => {
                        input == InputKind::Enter && (!reports_status || trip.state == Some(StatusState::Working))
                    }
                };
                if answered {
                    trip.return_at = trip.return_at.or(Some(now + limit::RETURN_DELAY_MS));
                }
            }
        }
    }

    /// 터미널 `id`의 신호 상태. 지금 들른 터미널의 상태가 바뀐 때만 본다.
    /// 권한·질문은 `blocked`를 벗어나면(중단해 idle이 된 경우 포함), 끝남·오류는 Enter를 보낸 뒤 `working`이 되면 답이다.
    /// 글자를 치던 중이면 신호 변화로 답이 되지 않는다.
    pub fn note_signal(
        &mut self,
        id: u32,
        state: Option<StatusState>,
        now: u64,
    ) {
        if let Some(trip) = self.trip.as_mut().filter(|trip| trip.current == id && trip.state != state) {
            trip.state = state;
            let answered = match trip.reason {
                WaitReason::Permission | WaitReason::Question => {
                    trip.draft != Draft::Typing && state != Some(StatusState::Blocked)
                }
                WaitReason::Error | WaitReason::Finished => {
                    trip.draft == Draft::Sent && state == Some(StatusState::Working)
                }
            };
            if answered {
                trip.return_at = trip.return_at.or(Some(now + limit::RETURN_DELAY_MS));
            }
        }
    }

    /// 사용자가 직접 다른 탭으로 옮겼다. 돌아가지 않고 들르기를 끝낸다.
    pub fn leave(&mut self) {
        self.trip = None;
    }

    /// 돌아갈 시각이 지났으면 출발한 자리를 한 번 돌려주고 들르기를 끝낸다.
    pub fn tick(
        &mut self,
        now: u64,
    ) -> Option<H> {
        self.trip.take_if(|trip| trip.return_at.is_some_and(|at| now >= at)).map(|trip| trip.origin)
    }

    /// 탭의 터미널 `old`가 새 터미널 `new`로 바뀌었다(계정 전환). 기억한 번호를 옮겨 들르기를 잇는다.
    /// `move_origin`은 출발한 자리 안의 번호를 옮긴다.
    ///
    /// 들른 터미널이 바뀌었으면 새 에이전트라 옛 이유와 답을 버리고, 다음 지시를 보낼 때(`Finished`)를 답으로 본다.
    /// 옛 권한·질문을 남기면 아직 `blocked`가 아닌 새 신호를 답으로 보고 바로 돌아간다.
    pub fn replace_terminal(
        &mut self,
        old: u32,
        new: u32,
        move_origin: impl FnOnce(&mut H),
    ) {
        if let Some(trip) = self.trip.as_mut() {
            move_origin(&mut trip.origin);
            if trip.origin_terminal == Some(old) {
                trip.origin_terminal = Some(new);
            }
            if trip.visited.remove(&old) {
                trip.visited.insert(new);
            }
            if trip.current == old {
                trip.enter(new, WaitReason::Finished);
            }
        }
    }

    /// 터미널 `id`가 닫혔다. 들른 터미널이면 바로 돌아갈 곳을 돌려주고, 출발한 터미널이면 돌아가지 않고 끝낸다.
    pub fn close_terminal(
        &mut self,
        id: u32,
    ) -> Option<Step<H>> {
        let is_current = self.trip.as_ref().is_some_and(|trip| trip.current == id);
        let mut step = None;
        if is_current {
            step = self.trip.take().map(|trip| Step::Back(trip.origin));
        } else if self.trip.as_ref().is_some_and(|trip| trip.origin_terminal == Some(id)) {
            self.trip = None;
        }
        step
    }

    /// 출발한 자리(파일 탭처럼 터미널이 아닌 것 포함)가 없어졌다. 돌아가지 않고 들르기를 끝낸다.
    pub fn close_origin(
        &mut self,
        gone: &H,
    ) {
        self.trip.take_if(|trip| trip.origin == *gone);
    }

    /// 출발한 자리. 들르는 중이 아니면 None이다. 호출자가 그 자리가 아직 있는지 확인할 때 쓴다.
    pub fn origin(&self) -> Option<&H> {
        self.trip.as_ref().map(|trip| &trip.origin)
    }

    /// 지금 들른 터미널과 그 이유. 들르는 중이 아니면 None이다.
    pub fn current(&self) -> Option<(u32, WaitReason)> {
        self.trip.as_ref().map(|trip| (trip.current, trip.reason))
    }

    /// 돌아갈 예정 시각. 호출자는 이 시각에 `tick`을 부른다.
    pub fn return_at(&self) -> Option<u64> {
        self.trip.as_ref().and_then(|trip| trip.return_at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BLOCKED: Option<StatusState> = Some(StatusState::Blocked);
    const WORKING: Option<StatusState> = Some(StatusState::Working);
    const DONE: Option<StatusState> = Some(StatusState::Done);
    const DELAY: u64 = limit::RETURN_DELAY_MS;

    fn permission(
        waiting: &mut Waiting,
        id: u32,
        now: u64,
    ) {
        waiting.observe(id, BLOCKED, Some("permission"), false, true, now);
    }

    fn finished(
        waiting: &mut Waiting,
        id: u32,
        now: u64,
    ) {
        waiting.observe(id, DONE, None, true, true, now);
    }

    fn visiting(reason: WaitReason) -> Visit<&'static str> {
        let mut visit = Visit::default();
        assert_eq!(visit.open("file", None, &[(2, reason)]), Some(Step::Go(2)));
        visit
    }

    #[test]
    fn test_blocked_waits_even_when_seen_and_error_or_done_only_while_unseen() {
        let reason = |state, kind, unseen| wait_reason(state, kind, unseen, true);
        assert_eq!(reason(BLOCKED, Some("permission"), false), Some(WaitReason::Permission));
        assert_eq!(reason(BLOCKED, None, false), Some(WaitReason::Permission));
        assert_eq!(reason(BLOCKED, Some("question"), false), Some(WaitReason::Question));
        assert_eq!(reason(Some(StatusState::Error), None, true), Some(WaitReason::Error));
        assert_eq!(reason(Some(StatusState::Error), None, false), None);
        for state in [DONE, Some(StatusState::Idle), None] {
            assert_eq!(reason(state, None, true), Some(WaitReason::Finished), "{state:?}");
            assert_eq!(reason(state, None, false), None, "{state:?}");
        }
        assert_eq!(reason(WORKING, None, true), None);
        assert_eq!(wait_reason(BLOCKED, None, true, false), None, "not an agent");
    }

    #[test]
    fn test_the_queue_puts_asking_before_finished_then_oldest_then_number() {
        let mut waiting = Waiting::default();
        finished(&mut waiting, 1, 10);
        permission(&mut waiting, 5, 30);
        permission(&mut waiting, 4, 30);
        waiting.observe(3, Some(StatusState::Error), None, true, true, 20);
        finished(&mut waiting, 2, 5);
        let ids: Vec<u32> = waiting.queue().into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, [3, 4, 5, 2, 1]);
        assert_eq!(waiting.n_waiting(), 5);
        waiting.forget(3);
        assert_eq!(waiting.n_waiting(), 4);
    }

    #[test]
    fn test_the_same_reason_keeps_its_start_time_and_a_new_reason_restarts_it() {
        let mut waiting = Waiting::default();
        permission(&mut waiting, 1, 10);
        permission(&mut waiting, 2, 20);
        permission(&mut waiting, 1, 30);
        assert_eq!(waiting.queue()[0].0, 1);
        waiting.observe(1, BLOCKED, Some("question"), false, true, 40);
        assert_eq!(waiting.queue()[0].0, 2);
    }

    #[test]
    fn test_an_answered_permission_leaves_the_queue_until_the_signal_changes() {
        let mut waiting = Waiting::default();
        permission(&mut waiting, 1, 10);
        waiting.note_input(1, InputKind::Other);
        waiting.note_input(1, InputKind::Escape);
        assert_eq!(waiting.n_waiting(), 1);
        waiting.note_input(1, InputKind::Enter);
        permission(&mut waiting, 1, 20);
        assert_eq!(waiting.n_waiting(), 0);
        waiting.observe(1, WORKING, None, false, true, 30);
        permission(&mut waiting, 1, 40);
        assert_eq!(waiting.n_waiting(), 1, "working in between makes the next request wait again");
        waiting.note_input(1, InputKind::Enter);
        waiting.observe(1, BLOCKED, Some("question"), false, true, 50);
        assert_eq!(waiting.n_waiting(), 1, "a change of kind clears the mark");
    }

    #[test]
    fn test_a_new_alert_brings_an_answered_permission_back_even_with_the_same_signal() {
        let mut waiting = Waiting::default();
        permission(&mut waiting, 1, 10);
        permission(&mut waiting, 2, 20);
        waiting.note_input(1, InputKind::Enter);
        waiting.note_alert(1, 30);
        permission(&mut waiting, 1, 40);
        let ids: Vec<u32> = waiting.queue().into_iter().map(|(id, _)| id).collect();
        assert_eq!(ids, [2, 1], "the new request waits from the time it arrived");
        waiting.note_alert(2, 50);
        assert_eq!(waiting.queue()[0].0, 2, "an unanswered request keeps its start time");
        waiting.note_alert(9, 50);
        assert_eq!(waiting.n_waiting(), 2);
    }

    #[test]
    fn test_a_digit_typed_after_text_is_not_an_answer_in_the_queue() {
        let mut waiting = Waiting::default();
        permission(&mut waiting, 1, 10);
        waiting.note_input(1, InputKind::Other);
        waiting.note_input(1, InputKind::Digit);
        permission(&mut waiting, 1, 20);
        assert_eq!(waiting.n_waiting(), 1);
        waiting.note_input(1, InputKind::Enter);
        assert_eq!(waiting.n_waiting(), 0, "enter sends the text and answers");
        // 새 신호의 대화창에는 앞에서 친 글자가 남지 않는다.
        permission(&mut waiting, 2, 30);
        waiting.note_input(2, InputKind::Other);
        waiting.observe(2, WORKING, None, false, true, 40);
        permission(&mut waiting, 2, 50);
        waiting.note_input(2, InputKind::Digit);
        assert_eq!(waiting.n_waiting(), 0);
    }

    #[test]
    fn test_enter_to_a_tool_already_working_answers_at_once() {
        for reason in [WaitReason::Finished, WaitReason::Error] {
            let mut visit = visiting(reason);
            visit.note_signal(2, DONE, 10);
            visit.note_input(2, InputKind::Enter, true, 100);
            visit.note_input(2, InputKind::Other, true, 110);
            visit.note_signal(2, WORKING, 200);
            assert_eq!(visit.return_at(), None);
            visit.note_input(2, InputKind::Enter, true, 3000);
            assert_eq!(visit.return_at(), Some(3000 + DELAY), "{reason:?}");
        }
    }

    #[test]
    fn test_digits_and_signal_changes_do_not_answer_while_text_is_being_typed() {
        for reason in [WaitReason::Permission, WaitReason::Question] {
            let mut visit = visiting(reason);
            visit.note_input(2, InputKind::Other, true, 100);
            visit.note_input(2, InputKind::Digit, true, 200);
            visit.note_signal(2, Some(StatusState::Idle), 300);
            assert_eq!(visit.return_at(), None, "{reason:?}");
            visit.note_input(2, InputKind::Enter, true, 400);
            assert_eq!(visit.return_at(), Some(400 + DELAY), "{reason:?}");
        }
        let mut visit = visiting(WaitReason::Question);
        visit.note_input(2, InputKind::Other, true, 100);
        visit.note_input(2, InputKind::Enter, true, 200);
        assert_eq!(visit.return_at(), None, "the question is still on screen");
        visit.note_signal(2, WORKING, 300);
        assert_eq!(visit.return_at(), Some(300 + DELAY));
    }

    #[test]
    fn test_a_question_answered_by_a_digit_alone_returns() {
        let mut visit = visiting(WaitReason::Question);
        visit.note_input(2, InputKind::Digit, true, 100);
        assert_eq!(visit.return_at(), None);
        visit.note_signal(2, WORKING, 200);
        assert_eq!(visit.return_at(), Some(200 + DELAY));
    }

    #[test]
    fn test_escape_does_not_cancel_and_the_return_time_stays_at_the_first_answer() {
        let mut visit = visiting(WaitReason::Permission);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.note_input(2, InputKind::Escape, true, 200);
        visit.note_input(2, InputKind::Enter, true, 300);
        visit.note_signal(2, WORKING, 350);
        visit.note_signal(2, WORKING, 360);
        visit.note_signal(2, DONE, 370);
        assert_eq!(visit.return_at(), Some(100 + DELAY));
    }

    #[test]
    fn test_input_does_not_answer_a_question_or_a_finished_terminal_in_the_queue() {
        let mut waiting = Waiting::default();
        waiting.observe(1, BLOCKED, Some("question"), false, true, 10);
        finished(&mut waiting, 2, 10);
        waiting.note_input(1, InputKind::Enter);
        waiting.note_input(2, InputKind::Enter);
        assert_eq!(waiting.n_waiting(), 2);
    }

    #[test]
    fn test_input_kind_reads_the_bytes_of_one_key() {
        assert_eq!(InputKind::of(b"\r"), InputKind::Enter);
        assert_eq!(InputKind::of(b"1"), InputKind::Digit);
        assert_eq!(InputKind::of(b"\x1b"), InputKind::Escape);
        for data in [&b"a"[..], b"12", b"\x1ba", b"ls\r"] {
            assert_eq!(InputKind::of(data), InputKind::Other, "{data:?}");
        }
    }

    #[test]
    fn test_input_kind_tells_movement_keys_from_text() {
        for data in [&b"\t"[..], b"\x1b[A", b"\x1bOB", b"\x1b[Z", b"\x1b[1;3C", b"\x1b[5~", b"\x1b[3~"] {
            assert_eq!(InputKind::of(data), InputKind::Move, "{data:?}");
        }
        // Alt+글자·Alt+Enter와 감싼 붙여넣기는 글이다.
        for data in [&b"\x1ba"[..], b"\x1b[", b"\x1bO", b"\x1b\r", b"\x1b\x7f", b"\x1b[200~a\x1b[201~"] {
            assert_eq!(InputKind::of(data), InputKind::Other, "{data:?}");
        }
    }

    #[test]
    fn test_movement_keys_neither_start_nor_end_typing() {
        let mut waiting = Waiting::default();
        permission(&mut waiting, 1, 10);
        waiting.note_input(1, InputKind::Move);
        waiting.note_input(1, InputKind::Digit);
        assert_eq!(waiting.n_waiting(), 0, "a digit after arrows still answers");
        permission(&mut waiting, 2, 10);
        waiting.note_input(2, InputKind::Other);
        waiting.note_input(2, InputKind::Move);
        waiting.note_input(2, InputKind::Digit);
        assert_eq!(waiting.n_waiting(), 1, "arrows do not end typing");

        for reason in [WaitReason::Permission, WaitReason::Question] {
            let mut visit = visiting(reason);
            visit.note_input(2, InputKind::Move, true, 100);
            assert_eq!(visit.return_at(), None);
            visit.note_signal(2, WORKING, 200);
            assert_eq!(visit.return_at(), Some(200 + DELAY), "{reason:?}");
        }
        let mut visit = visiting(WaitReason::Permission);
        visit.note_input(2, InputKind::Other, true, 100);
        visit.note_input(2, InputKind::Move, true, 110);
        visit.note_input(2, InputKind::Digit, true, 120);
        assert_eq!(visit.return_at(), None, "arrows do not end typing");
    }

    #[test]
    fn test_a_movement_key_during_the_delay_cancels_the_return() {
        let mut visit = visiting(WaitReason::Permission);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.note_input(2, InputKind::Move, true, 200);
        assert_eq!(visit.return_at(), None);
        visit.note_signal(2, WORKING, 300);
        assert_eq!(visit.return_at(), None);
        visit.note_input(2, InputKind::Enter, true, 400);
        assert_eq!(visit.return_at(), Some(400 + DELAY));
    }

    #[test]
    fn test_replacing_the_visited_terminal_keeps_the_visit_and_waits_for_a_new_answer() {
        let mut visit = visiting(WaitReason::Permission);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.replace_terminal(2, 20, |_| {});
        assert_eq!(visit.current(), Some((20, WaitReason::Finished)));
        assert_eq!(visit.return_at(), None, "the old terminal's answer is not carried over");
        visit.note_signal(20, Some(StatusState::Idle), 200);
        assert_eq!(visit.return_at(), None);
        visit.note_input(20, InputKind::Enter, false, 300);
        assert_eq!(visit.return_at(), Some(300 + DELAY));
    }

    #[test]
    fn test_replacing_the_origin_or_a_visited_terminal_keeps_the_way_back() {
        let queue = [(2, WaitReason::Permission), (3, WaitReason::Permission)];
        let mut visit: Visit<u32> = Visit::default();
        visit.open(1, Some(1), &queue);
        visit.open(2, Some(2), &queue);
        visit.replace_terminal(1, 10, |origin| *origin = 10);
        visit.replace_terminal(2, 20, |_| {});
        assert_eq!(visit.current(), Some((3, WaitReason::Permission)));
        let replaced = [(10, WaitReason::Finished), (20, WaitReason::Finished)];
        assert_eq!(visit.open(3, Some(3), &replaced), Some(Step::Back(10)), "both count as already visited");
        let mut visit: Visit<u32> = Visit::default();
        visit.open(1, Some(1), &queue);
        visit.replace_terminal(1, 10, |origin| *origin = 10);
        assert_eq!(visit.close_terminal(10), None);
        assert_eq!(visit.current(), None, "closing the replaced origin ends the visit");
    }

    #[test]
    fn test_opening_goes_past_the_current_terminal_then_through_the_rest_and_back() {
        let queue = [(1, WaitReason::Permission), (2, WaitReason::Finished), (3, WaitReason::Finished)];
        let mut visit: Visit<&str> = Visit::default();
        assert_eq!(visit.open("one", Some(1), &queue), Some(Step::Go(2)));
        assert_eq!(visit.current(), Some((2, WaitReason::Finished)));
        assert_eq!(visit.open("two", Some(2), &queue), Some(Step::Go(3)));
        assert_eq!(visit.open("three", Some(3), &queue), Some(Step::Back("one")));
        assert_eq!(visit.current(), None);
    }

    #[test]
    fn test_opening_with_nothing_else_waiting_does_nothing() {
        let mut visit: Visit<&str> = Visit::default();
        assert_eq!(visit.open("one", Some(1), &[(1, WaitReason::Permission)]), None);
        assert_eq!(visit.open("one", Some(1), &[]), None);
        assert_eq!(visit.current(), None);
    }

    #[test]
    fn test_a_permission_answer_returns_once_after_the_delay() {
        for input in [InputKind::Enter, InputKind::Digit] {
            let mut visit = visiting(WaitReason::Permission);
            visit.note_input(9, input, true, 100);
            assert_eq!(visit.return_at(), None, "another terminal's input is ignored");
            visit.note_input(2, input, true, 100);
            assert_eq!(visit.return_at(), Some(100 + DELAY));
            assert_eq!(visit.tick(99 + DELAY), None);
            assert_eq!(visit.tick(100 + DELAY), Some("file"));
            assert_eq!(visit.tick(100 + DELAY), None);
        }
    }

    #[test]
    fn test_a_question_is_answered_only_by_leaving_blocked() {
        let mut visit = visiting(WaitReason::Question);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.note_input(2, InputKind::Digit, true, 100);
        visit.note_signal(2, BLOCKED, 150);
        assert_eq!(visit.return_at(), None);
        visit.note_signal(2, Some(StatusState::Idle), 200);
        assert_eq!(visit.return_at(), Some(200 + DELAY));
        visit.note_signal(2, WORKING, 300);
        assert_eq!(visit.return_at(), Some(200 + DELAY), "a later change does not postpone");
    }

    #[test]
    fn test_leaving_blocked_answers_a_permission() {
        let mut visit = visiting(WaitReason::Permission);
        visit.note_signal(2, WORKING, 200);
        assert_eq!(visit.return_at(), Some(200 + DELAY));
    }

    #[test]
    fn test_a_finished_tool_with_signals_needs_enter_and_then_working() {
        for reason in [WaitReason::Finished, WaitReason::Error] {
            let mut visit = visiting(reason);
            visit.note_signal(2, WORKING, 50);
            assert_eq!(visit.return_at(), None, "working without enter");
            visit.note_signal(2, DONE, 60);
            visit.note_input(2, InputKind::Enter, true, 100);
            assert_eq!(visit.return_at(), None);
            visit.note_signal(2, WORKING, 200);
            assert_eq!(visit.return_at(), Some(200 + DELAY), "{reason:?}");
        }
    }

    #[test]
    fn test_a_finished_tool_without_signals_is_answered_by_enter() {
        let mut visit = visiting(WaitReason::Finished);
        visit.note_input(2, InputKind::Digit, false, 90);
        assert_eq!(visit.return_at(), None);
        visit.note_input(2, InputKind::Enter, false, 100);
        assert_eq!(visit.return_at(), Some(100 + DELAY));
    }

    #[test]
    fn test_typing_during_the_delay_cancels_the_return_but_not_the_visit() {
        for input in [InputKind::Other, InputKind::Digit] {
            let mut visit = visiting(WaitReason::Permission);
            visit.note_input(2, InputKind::Enter, true, 100);
            visit.note_input(2, input, true, 200);
            assert_eq!(visit.return_at(), None, "{input:?}");
            assert_eq!(visit.tick(10_000), None);
            assert_eq!(visit.current(), Some((2, WaitReason::Permission)));
            visit.note_input(2, InputKind::Enter, true, 300);
            assert_eq!(visit.return_at(), Some(300 + DELAY));
        }
    }

    #[test]
    fn test_after_a_cancel_only_enter_answers_again_and_signal_changes_do_not() {
        for reason in [WaitReason::Permission, WaitReason::Question] {
            let mut visit = visiting(reason);
            visit.note_signal(2, WORKING, 100);
            assert_eq!(visit.return_at(), Some(100 + DELAY));
            visit.note_input(2, InputKind::Other, true, 200);
            for (state, now) in [(DONE, 300), (BLOCKED, 400), (WORKING, 500)] {
                visit.note_signal(2, state, now);
                assert_eq!(visit.return_at(), None, "{reason:?} {state:?}");
            }
            visit.note_input(2, InputKind::Digit, true, 600);
            assert_eq!(visit.return_at(), None, "{reason:?}");
            visit.note_input(2, InputKind::Enter, true, 700);
            assert_eq!(visit.return_at(), Some(700 + DELAY), "{reason:?}");
        }
    }

    #[test]
    fn test_after_a_cancel_a_finished_tool_with_signals_still_needs_working_after_enter() {
        let mut visit = visiting(WaitReason::Finished);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.note_signal(2, WORKING, 200);
        visit.note_input(2, InputKind::Other, true, 300);
        visit.note_signal(2, DONE, 400);
        visit.note_signal(2, WORKING, 500);
        assert_eq!(visit.return_at(), None, "working without a new enter");
        visit.note_signal(2, DONE, 600);
        visit.note_input(2, InputKind::Enter, true, 700);
        assert_eq!(visit.return_at(), None);
        visit.note_signal(2, WORKING, 800);
        assert_eq!(visit.return_at(), Some(800 + DELAY));
    }

    #[test]
    fn test_going_to_the_next_terminal_forgets_the_cancel() {
        let mut visit = visiting(WaitReason::Permission);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.note_input(2, InputKind::Other, true, 200);
        assert_eq!(visit.open("file", Some(2), &[(3, WaitReason::Question)]), Some(Step::Go(3)));
        visit.note_signal(3, WORKING, 300);
        assert_eq!(visit.return_at(), Some(300 + DELAY));
    }

    #[test]
    fn test_typing_between_enter_and_working_drops_that_enter() {
        let mut visit = visiting(WaitReason::Finished);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.note_input(2, InputKind::Other, true, 110);
        visit.note_signal(2, WORKING, 200);
        assert_eq!(visit.return_at(), None);
    }

    #[test]
    fn test_moving_by_hand_ends_the_visit_without_returning() {
        let mut visit = visiting(WaitReason::Permission);
        visit.note_input(2, InputKind::Enter, true, 100);
        visit.leave();
        assert_eq!(visit.tick(10_000), None);
        assert_eq!(visit.current(), None);
    }

    #[test]
    fn test_closing_the_visited_terminal_goes_back_and_closing_the_origin_ends_the_visit() {
        let mut visit = visiting(WaitReason::Permission);
        assert_eq!(visit.close_terminal(7), None);
        assert_eq!(visit.close_terminal(2), Some(Step::Back("file")));
        assert_eq!(visit.current(), None);
        let mut visit = visiting(WaitReason::Permission);
        visit.close_origin(&"other");
        assert!(visit.current().is_some());
        visit.close_origin(&"file");
        assert_eq!(visit.current(), None);
        let mut visit: Visit<&str> = Visit::default();
        visit.open("one", Some(1), &[(2, WaitReason::Permission)]);
        assert_eq!(visit.close_terminal(1), None);
        assert_eq!(visit.current(), None);
    }
}
