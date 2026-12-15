//! 팝업 메뉴의 키보드 이동: ↑·↓·Home·End로 강조 항목을 옮기고 Enter로 강조 항목을 실행한다.
//! 화면을 모르는 순수 규칙이라 창 없이 시험한다. 마우스를 올린 항목도 같은 강조 하나를 공유한다.

/// 메뉴 안 이동 키.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavKey {
    Up,
    Down,
    Home,
    End,
}

impl NavKey {
    /// 창 도구의 키 이름(`up`·`down`·`home`·`end`)이 이동 키이면 그 키다.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "up" => Some(Self::Up),
            "down" => Some(Self::Down),
            "home" => Some(Self::Home),
            "end" => Some(Self::End),
            _ => None,
        }
    }
}

/// 열린 메뉴의 강조 항목. 메뉴를 막 열었을 때는 강조가 없다.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MenuNav {
    pub highlight: Option<usize>,
}

impl MenuNav {
    /// `key`만큼 강조를 옮긴다. 항목이 없으면 강조도 없다.
    ///
    /// 끝을 넘으면 반대쪽 끝으로 돈다(기존 앱의 메뉴와 같다). 강조가 없을 때 ↓는 첫 항목, ↑는 마지막 항목이다.
    /// 구분선은 항목 위에 그어진 선일 뿐 항목이 아니므로 이동에 영향이 없다.
    ///
    /// Examples
    /// --------
    /// | 항목 수 | 강조 | 키   | 결과 |
    /// |---------|------|------|------|
    /// | 3       | 없음 | ↓    | 0    |
    /// | 3       | 없음 | ↑    | 2    |
    /// | 3       | 2    | ↓    | 0    |
    /// | 3       | 0    | ↑    | 2    |
    /// | 3       | 1    | Home | 0    |
    /// | 3       | 1    | End  | 2    |
    /// | 0       | 없음 | ↓    | 없음 |
    pub fn step(
        &mut self,
        key: NavKey,
        n_items: usize,
    ) {
        self.highlight = if n_items == 0 {
            None
        } else {
            let last = n_items - 1;
            Some(match (key, self.highlight) {
                (NavKey::Home, _) => 0,
                (NavKey::End, _) => last,
                (NavKey::Down, None) => 0,
                (NavKey::Down, Some(at)) => (at + 1) % n_items,
                (NavKey::Up, None) => last,
                (NavKey::Up, Some(at)) => (at + n_items - 1) % n_items,
            })
        };
    }

    /// `step`과 같되 고를 수 없는 항목(`is_pickable`이 거짓)은 건너뛴다. 항목 수는 `is_pickable`의 길이다.
    ///
    /// 끝을 넘으면 반대쪽 끝의 고를 수 있는 항목으로 돈다. 강조가 없을 때 ↓는 첫 번째, ↑는 마지막으로 고를 수 있는 항목이고,
    /// Home·End는 첫 번째·마지막으로 고를 수 있는 항목이다. 고를 수 있는 항목이 없으면 강조도 없다.
    ///
    /// Examples
    /// --------
    /// | 고를 수 있음      | 강조 | 키   | 결과 |
    /// |-------------------|------|------|------|
    /// | 참 거짓 참        | 0    | ↓    | 2    |
    /// | 참 거짓 참        | 2    | ↓    | 0    |
    /// | 거짓 참 참        | 없음 | ↓    | 1    |
    /// | 참 참 거짓        | 없음 | ↑    | 1    |
    /// | 거짓 참 거짓      | 1    | ↓    | 1    |
    /// | 거짓 거짓         | 없음 | ↓    | 없음 |
    pub fn step_among(
        &mut self,
        key: NavKey,
        is_pickable: &[bool],
    ) {
        let n_items = is_pickable.len();
        let pickable_at = |at: usize| is_pickable.get(at).copied().unwrap_or(false);
        // `from`에서 `distance`칸 앞(또는 뒤)의 고를 수 있는 첫 항목. 한 바퀴 돌아 제자리까지 본다.
        let find_from = |from: usize, forward: bool| {
            (1..=n_items)
                .map(
                    |distance| {
                        if forward { (from + distance) % n_items } else { (from + n_items - distance) % n_items }
                    },
                )
                .find(|at| pickable_at(*at))
        };
        self.highlight = match (key, self.highlight) {
            (NavKey::Home, _) | (NavKey::Down, None) => (0..n_items).find(|at| pickable_at(*at)),
            (NavKey::End, _) | (NavKey::Up, None) => (0..n_items).rev().find(|at| pickable_at(*at)),
            (NavKey::Down, Some(at)) => find_from(at.min(n_items.saturating_sub(1)), true),
            (NavKey::Up, Some(at)) => find_from(at.min(n_items.saturating_sub(1)), false),
        };
    }

    /// 마우스를 올린 항목으로 강조를 옮긴다.
    pub fn hover(
        &mut self,
        index: usize,
    ) {
        self.highlight = Some(index);
    }

    /// Enter가 실행할 항목의 번호. 강조가 항목 수 안에 있을 때만 있다.
    pub fn chosen(
        &self,
        n_items: usize,
    ) -> Option<usize> {
        self.highlight.filter(|at| *at < n_items)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn after(
        keys: &[NavKey],
        n_items: usize,
    ) -> Option<usize> {
        let mut nav = MenuNav::default();
        for key in keys {
            nav.step(*key, n_items);
        }
        nav.highlight
    }

    #[test]
    fn test_c_sync_9_arrow_keys_start_at_the_first_or_last_item_and_wrap_around_the_ends() {
        assert_eq!(after(&[NavKey::Down], 3), Some(0));
        assert_eq!(after(&[NavKey::Up], 3), Some(2));
        assert_eq!(after(&[NavKey::Down, NavKey::Down, NavKey::Down, NavKey::Down], 3), Some(0));
        assert_eq!(after(&[NavKey::Down, NavKey::Up], 3), Some(2));
        assert_eq!(after(&[NavKey::Down], 1), Some(0));
        assert_eq!(after(&[NavKey::Up, NavKey::Up], 1), Some(0));
    }

    fn after_among(
        keys: &[NavKey],
        is_pickable: &[bool],
    ) -> Option<usize> {
        let mut nav = MenuNav::default();
        for key in keys {
            nav.step_among(*key, is_pickable);
        }
        nav.highlight
    }

    #[test]
    fn test_step_among_skips_the_items_that_cannot_be_picked_and_wraps_around() {
        let pickable = [true, false, true, false, true];
        assert_eq!(after_among(&[NavKey::Down], &pickable), Some(0));
        assert_eq!(after_among(&[NavKey::Down, NavKey::Down], &pickable), Some(2));
        assert_eq!(after_among(&[NavKey::Down, NavKey::Down, NavKey::Down], &pickable), Some(4));
        assert_eq!(after_among(&[NavKey::Down, NavKey::Down, NavKey::Down, NavKey::Down], &pickable), Some(0));
        assert_eq!(after_among(&[NavKey::Up], &pickable), Some(4));
        assert_eq!(after_among(&[NavKey::Up, NavKey::Up], &pickable), Some(2));
        assert_eq!(after_among(&[NavKey::Down, NavKey::Up], &pickable), Some(4));
        assert_eq!(after_among(&[NavKey::Down, NavKey::Down, NavKey::Home], &pickable), Some(0));
        assert_eq!(after_among(&[NavKey::End], &[false, true, true, false]), Some(2));
        assert_eq!(after_among(&[NavKey::Home], &[false, true, true, false]), Some(1));
    }

    #[test]
    fn test_step_among_stays_on_the_only_pickable_item_and_has_no_highlight_without_one() {
        assert_eq!(after_among(&[NavKey::Down, NavKey::Down], &[false, true, false]), Some(1));
        assert_eq!(after_among(&[NavKey::Down, NavKey::Up], &[false, true, false]), Some(1));
        assert_eq!(after_among(&[NavKey::Down], &[false, false]), None);
        assert_eq!(after_among(&[NavKey::Up, NavKey::End, NavKey::Home], &[false, false]), None);
        assert_eq!(after_among(&[NavKey::Down], &[]), None);
        // 강조가 고를 수 없는 항목에 있어도(목록이 바뀐 경우) 다음 키는 고를 수 있는 항목으로 간다.
        let mut nav = MenuNav { highlight: Some(1) };
        nav.step_among(NavKey::Down, &[true, false, true]);
        assert_eq!(nav.highlight, Some(2));
        let mut nav = MenuNav { highlight: Some(7) };
        nav.step_among(NavKey::Up, &[true, false, true]);
        assert_eq!(nav.highlight, Some(0), "a highlight beyond the items counts as the last item");
    }

    #[test]
    fn test_c_sync_10_home_and_end_jump_to_the_ends_from_anywhere() {
        assert_eq!(after(&[NavKey::Down, NavKey::Down, NavKey::Home], 4), Some(0));
        assert_eq!(after(&[NavKey::End], 4), Some(3));
        assert_eq!(after(&[NavKey::Down, NavKey::End, NavKey::Home], 4), Some(0));
    }

    #[test]
    fn test_c_sync_11_an_empty_menu_has_no_highlight_and_enter_runs_only_a_highlight_inside_the_items() {
        assert_eq!(after(&[NavKey::Down, NavKey::End], 0), None);
        let mut nav = MenuNav::default();
        assert_eq!(nav.chosen(3), None, "nothing is highlighted yet");
        nav.hover(1);
        assert_eq!(nav.chosen(3), Some(1), "the mouse and the keys share one highlight");
        nav.step(NavKey::Down, 3);
        assert_eq!(nav.chosen(3), Some(2));
        assert_eq!(nav.chosen(2), None, "a stale highlight beyond the items runs nothing");
        assert_eq!(NavKey::from_name("home"), Some(NavKey::Home));
        assert_eq!(NavKey::from_name("enter"), None);
    }
}
