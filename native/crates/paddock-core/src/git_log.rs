//! 커밋 이력 규칙: `git log` 출력 읽기와 커밋 시각을 "3 hours ago" 꼴의 상대 시간으로 적기.

/// 이력 목록에 보일 최근 커밋 수.
pub const LIMIT: usize = 50;

/// 이력의 커밋 하나.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// 줄임 해시. git이 저장소 안에서 겹치지 않을 만큼 길이를 정한다.
    pub hash: String,
    /// 커밋 메시지 첫 줄.
    pub subject: String,
    pub author: String,
    /// 커밋 시각(유닉스 초).
    pub time: i64,
}

/// `git_args::log` 출력(필드는 0x1f, 커밋끼리는 NUL로 나뉨)을 읽는다. 필드가 모자란 커밋은 건너뛴다.
///
/// Examples
/// --------
/// | 출력(0x1f를 `|`, NUL을 `␀`로)                        | 결과                               |
/// |-----------------------------------------------------------|------------------------------------|
/// | `abc1234|Fix bug|Kim|1700000000␀`                       | 커밋 하나                          |
/// | `abc1234|Fix|Kim|1700000000␀\ndef5678|Add|Lee|1699999000` | 커밋 둘(앞 줄바꿈은 무시)           |
/// | `broken␀`                                               | 빈 목록                            |
pub fn parse_log(bytes: &[u8]) -> Vec<Commit> {
    let text = String::from_utf8_lossy(bytes);
    text.split('\0')
        .filter_map(|record| {
            let mut fields = record.trim_start_matches(['\n', '\r']).split('\u{1f}');
            match (fields.next(), fields.next(), fields.next(), fields.next()) {
                (Some(hash), Some(subject), Some(author), Some(time)) if !hash.is_empty() => Some(Commit {
                    hash: hash.to_string(),
                    subject: subject.to_string(),
                    author: author.to_string(),
                    time: time.trim().parse().unwrap_or(0),
                }),
                _ => None,
            }
        })
        .collect()
}

/// 커밋 시각을 지금 기준 상대 시간으로 적는다. 시계가 어긋나 미래 시각이면 `just now`다.
///
/// Examples
/// --------
/// | 지난 시간  | 결과            |
/// |------------|-----------------|
/// | 30초       | `just now`      |
/// | 1분        | `1 minute ago`  |
/// | 5시간      | `5 hours ago`   |
/// | 3일        | `3 days ago`    |
/// | 14일       | `2 weeks ago`   |
/// | 65일       | `2 months ago`  |
/// | 800일      | `2 years ago`   |
pub fn relative_time(
    now: i64,
    then: i64,
) -> String {
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    const WEEK: i64 = 7 * DAY;
    const MONTH: i64 = 30 * DAY;
    const YEAR: i64 = 365 * DAY;
    let elapsed = (now - then).max(0);
    let (n_units, unit) = match elapsed {
        e if e < MINUTE => (0, ""),
        e if e < HOUR => (e / MINUTE, "minute"),
        e if e < DAY => (e / HOUR, "hour"),
        e if e < WEEK => (e / DAY, "day"),
        e if e < MONTH => (e / WEEK, "week"),
        e if e < YEAR => (e / MONTH, "month"),
        e => (e / YEAR, "year"),
    };
    match n_units {
        0 => "just now".to_string(),
        1 => format!("1 {unit} ago"),
        n => format!("{n} {unit}s ago"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_log_output_is_read_into_commits_and_broken_records_are_skipped() {
        let bytes =
            "abc1234\u{1f}Fix: a|b\u{1f}김 개발\u{1f}1700000000\0\ndef5678\u{1f}Add\u{1f}Lee\u{1f}1699999000\0broken\0";
        let commits = parse_log(bytes.as_bytes());
        assert_eq!(
            commits,
            [
                Commit {
                    hash: "abc1234".into(),
                    subject: "Fix: a|b".into(),
                    author: "김 개발".into(),
                    time: 1_700_000_000
                },
                Commit { hash: "def5678".into(), subject: "Add".into(), author: "Lee".into(), time: 1_699_999_000 },
            ]
        );
        assert!(parse_log(b"").is_empty());
    }

    #[test]
    fn test_relative_time_picks_the_largest_whole_unit() {
        let now = 1_000_000_000;
        let ago = |seconds: i64| relative_time(now, now - seconds);
        assert_eq!(ago(30), "just now");
        assert_eq!(ago(-500), "just now", "a commit from the future");
        assert_eq!(ago(60), "1 minute ago");
        assert_eq!(ago(5 * 3600), "5 hours ago");
        assert_eq!(ago(3 * 86_400), "3 days ago");
        assert_eq!(ago(14 * 86_400), "2 weeks ago");
        assert_eq!(ago(65 * 86_400), "2 months ago");
        assert_eq!(ago(800 * 86_400), "2 years ago");
    }
}
