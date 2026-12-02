//! 사건이 이어지는 동안 일을 미루는 규칙: 같은 이름의 사건이 다시 오면 앞서 걸어 둔 기다림을 낡은 것으로 만든다.
//!
//! 시계를 모르는 순수 규칙이다. 기다리는 일(타이머)은 호출자가 맡고, 기다림이 끝났을 때 이 기다림이 아직 최신인지만 여기서 묻는다.
use std::collections::HashMap;

/// 이름별로 가장 마지막에 걸린 기다림의 번호를 쥔다.
#[derive(Clone, Debug, Default)]
pub struct Debounce {
    latest: HashMap<String, u64>,
    next: u64,
}

impl Debounce {
    /// `name`의 사건이 일어났다. 이 사건의 기다림 번호를 돌려주며, 같은 이름의 앞선 기다림은 낡은 것이 된다.
    pub fn note(
        &mut self,
        name: &str,
    ) -> u64 {
        self.next += 1;
        self.latest.insert(name.to_string(), self.next);
        self.next
    }

    /// 번호 `token`이 `name`의 마지막 기다림인지. 기다림이 끝났을 때 참이면 그 사이 새 사건이 없었다는 뜻이다.
    ///
    /// Examples
    /// --------
    /// | 걸어 둔 순서                    | 묻는 것        | 결과  |
    /// |---------------------------------|----------------|-------|
    /// | a(1)                            | a, 1           | true  |
    /// | a(1), a(2)                      | a, 1           | false |
    /// | a(1), b(2)                      | a, 1           | true  |
    /// | a(1), forget(a)                 | a, 1           | false |
    pub fn is_latest(
        &self,
        name: &str,
        token: u64,
    ) -> bool {
        self.latest.get(name) == Some(&token)
    }

    /// `name`의 기다림을 모두 낡은 것으로 만든다(기다리던 일을 지금 했거나 필요가 없어졌을 때).
    pub fn forget(
        &mut self,
        name: &str,
    ) {
        self.latest.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_only_the_last_wait_of_a_name_is_latest() {
        let mut debounce = Debounce::default();
        let first = debounce.note("a");
        assert!(debounce.is_latest("a", first));
        let second = debounce.note("a");
        assert!(!debounce.is_latest("a", first));
        assert!(debounce.is_latest("a", second));
    }

    #[test]
    fn test_names_do_not_disturb_each_other() {
        let mut debounce = Debounce::default();
        let a = debounce.note("a");
        let b = debounce.note("b");
        assert!(debounce.is_latest("a", a));
        assert!(debounce.is_latest("b", b));
    }

    #[test]
    fn test_forgetting_makes_a_pending_wait_stale_and_an_unknown_name_is_never_latest() {
        let mut debounce = Debounce::default();
        let a = debounce.note("a");
        debounce.forget("a");
        assert!(!debounce.is_latest("a", a));
        assert!(!debounce.is_latest("unknown", 1));
        let again = debounce.note("a");
        assert!(again > a && debounce.is_latest("a", again));
    }
}
