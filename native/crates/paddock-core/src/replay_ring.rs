//! 터미널당 원시 출력 링 버퍼. 재접속 때 처음부터 다시 보낼 바이트를 담는다.
use crate::terminal_modes::ModeTracker;

/// 터미널마다 보관하는 원시 출력 바이트 수(1 MiB). 데몬이 링을 이 크기로 만들고, 앱은 재생이 이만큼 찼는지로 앞이 잘렸는지 안다.
pub const RING_BYTES: usize = 1 << 20;

/// 고정 용량 링 버퍼. 가득 차면 가장 오래된 바이트부터 덮는다.
pub struct ReplayRing {
    buf: Vec<u8>,
    // 다음에 쓸 위치.
    head: usize,
    // 담긴 바이트 수(용량 이하).
    len: usize,
    // 링에서 밀려난 바이트가 켜거나 끈 터미널 모드. 재생 맨 앞에 접두로 붙인다(`replay`).
    evicted: ModeTracker,
}

impl ReplayRing {
    /// 비어 있는 링. `capacity`는 0보다 커야 한다.
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "ring capacity must be positive");
        Self { buf: vec![0u8; capacity], head: 0, len: 0, evicted: ModeTracker::new() }
    }

    /// 바이트를 링 끝에 덧붙인다. 가득 차면 가장 오래된 바이트부터 덮는다.
    pub fn push(
        &mut self,
        data: &[u8],
    ) {
        let cap = self.buf.len();
        // 덮어쓰기 전에, 이번 쓰기로 밀려나는 가장 오래된 바이트를 모드 기억에 먹인다.
        let n_evicted = (self.len + data.len()).saturating_sub(cap);
        if n_evicted > 0 {
            self.note_evicted(n_evicted, data);
        }
        // 쓰기가 용량보다 크면 마지막 용량만큼만 남는다.
        let data = if data.len() > cap { &data[data.len() - cap..] } else { data };
        let first = (cap - self.head).min(data.len());
        self.buf[self.head..self.head + first].copy_from_slice(&data[..first]);
        let rest = data.len() - first;
        if rest > 0 {
            self.buf[..rest].copy_from_slice(&data[first..]);
        }
        self.head = (self.head + data.len()) % cap;
        self.len = (self.len + data.len()).min(cap);
    }

    /// 이번 쓰기(`data`)로 밀려나는 `n_evicted`바이트를 모드 기억에 먹인다. 밀려나는 바이트는 담긴 내용의 앞쪽이고,
    /// 담긴 내용보다 많이 밀려나면 `data`의 앞쪽까지 이어진다.
    fn note_evicted(
        &mut self,
        n_evicted: usize,
        data: &[u8],
    ) {
        let cap = self.buf.len();
        let n_old = n_evicted.min(self.len);
        let start = (self.head + cap - self.len) % cap;
        let first = n_old.min(cap - start);
        self.evicted.feed(&self.buf[start..start + first]);
        self.evicted.feed(&self.buf[..n_old - first]);
        self.evicted.feed(&data[..n_evicted - n_old]);
    }

    /// 재생으로 보낼 바이트: 밀려난 출력이 켜거나 끈 터미널 모드를 되살리는 접두, 그다음 `snapshot`.
    ///
    /// 링이 한 바퀴 돌아 앞이 잘리면 시작 때 낸 모드(붙여넣기 감싸기 등)가 재생에서 사라진다. 그 모드 가운데 기본값과 다른 것만
    /// `ESC [ ? Pm h|l`로 앞에 붙인다. 링의 시작이 이스케이프 열 중간이면 그 꼬리를 접두에 반영하고 재생에서는 덜어 내, 접두와 섞여 깨지지 않는다.
    /// 한 번도 밀려나지 않은 링은 접두가 없어 `snapshot`과 같다.
    ///
    /// Examples
    /// --------
    /// | 담긴 상태                                         | 결과                                  |
    /// |---------------------------------------------------|---------------------------------------|
    /// | 용량 미만                                         | `snapshot`과 같음                     |
    /// | 처음에 `ESC[?2004h`를 내고 용량을 넘겨 씀         | `ESC[?2004h` + `snapshot`             |
    /// | 밀려난 끝이 `ESC[?20`이고 링이 `04h…`로 시작      | `ESC[?2004h` + (`04h`를 뺀 `snapshot`) |
    pub fn replay(&self) -> Vec<u8> {
        let ring = self.snapshot();
        let mut modes = self.evicted.clone();
        let n_tail = modes.finish_pending(&ring);
        let mut out = modes.prefix();
        out.extend_from_slice(&ring[n_tail..]);
        out
    }

    /// 오래된 순으로 복사한 내용. 링이 한 바퀴 돌아 시작이 글자 중간이면 UTF-8 이어지는 바이트를 버려 글자 경계에서 시작한다.
    ///
    /// Examples
    /// --------
    /// | 담긴 상태                         | 결과                              |
    /// |-----------------------------------|-----------------------------------|
    /// | 용량 미만                         | 쓴 순서 그대로                    |
    /// | 가득 참, 시작이 한글 둘째 바이트  | 그 글자를 통째로 버리고 다음 글자부터 |
    pub fn snapshot(&self) -> Vec<u8> {
        let cap = self.buf.len();
        let start = (self.head + cap - self.len) % cap;
        let mut out = Vec::with_capacity(self.len);
        if start + self.len <= cap {
            out.extend_from_slice(&self.buf[start..start + self.len]);
        } else {
            out.extend_from_slice(&self.buf[start..]);
            out.extend_from_slice(&self.buf[..self.head]);
        }
        let wrapped = self.len == cap;
        let mut skip = 0;
        if wrapped {
            while skip < out.len() && (out[skip] & 0xc0) == 0x80 {
                skip += 1;
            }
        }
        out.drain(..skip);
        out
    }

    /// 가장 최근에 담긴 바이트를 최대 `max_bytes`개 오래된 순으로 복사한다. 링 전체(`snapshot`)를 복사하지 않아도 되는 화면 꼬리용이다.
    ///
    /// 담긴 바이트가 `max_bytes`개 이하이면 `snapshot`과 같다. 더 많으면 뒤쪽 `max_bytes`개를 돌려주며 시작이 글자 중간일 수 있으므로
    /// 호출자가 글자 경계를 맞춘다(`terminal_history::output_tail`).
    ///
    /// Examples
    /// --------
    /// | 담긴 내용     | `max_bytes` | 결과    |
    /// |---------------|-------------|---------|
    /// | `abcde`       | 3           | `cde`   |
    /// | `abcde`       | 9           | `abcde` |
    pub fn last_bytes(
        &self,
        max_bytes: usize,
    ) -> Vec<u8> {
        if max_bytes >= self.len {
            self.snapshot()
        } else {
            let cap = self.buf.len();
            let start = (self.head + cap - max_bytes) % cap;
            let mut out = Vec::with_capacity(max_bytes);
            if start + max_bytes <= cap {
                out.extend_from_slice(&self.buf[start..start + max_bytes]);
            } else {
                out.extend_from_slice(&self.buf[start..]);
                out.extend_from_slice(&self.buf[..self.head]);
            }
            out
        }
    }

    /// 지금 담긴 바이트 수(용량 이하).
    pub fn len(&self) -> usize {
        self.len
    }

    /// 담긴 바이트가 없는가.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_c_d3a_ring_keeps_order() {
        let mut ring = ReplayRing::new(8);
        ring.push(b"abc");
        ring.push(b"de");
        assert_eq!(ring.snapshot(), b"abcde");
        assert_eq!(ring.len(), 5);
    }

    #[test]
    fn test_c_d11c_last_bytes_returns_the_newest_bytes_across_the_wrap_point() {
        let mut ring = ReplayRing::new(8);
        ring.push(b"abcde");
        assert_eq!(ring.last_bytes(3), b"cde");
        assert_eq!(ring.last_bytes(9), b"abcde");
        ring.push(b"fghij");
        assert_eq!(ring.last_bytes(6), b"efghij");
        assert_eq!(ring.last_bytes(8), b"cdefghij");
    }

    #[test]
    fn test_c_d3a_ring_wrapped_starts_at_char_boundary() {
        // "가나"는 6바이트이고 용량은 5바이트라, 그대로 자르면 "가"의 둘째 바이트에서 시작한다. 그래서 "가" 전체를 버린다.
        let mut ring = ReplayRing::new(5);
        ring.push("가나".as_bytes());
        assert_eq!(ring.snapshot(), "나".as_bytes());
    }

    #[test]
    fn test_c_d3a_ring_oversized_write_keeps_tail() {
        let mut ring = ReplayRing::new(4);
        ring.push(b"0123456789");
        assert_eq!(ring.snapshot(), b"6789");
    }

    #[test]
    fn test_replay_restores_modes_set_by_evicted_output() {
        // 시작에 감싸기를 켜고 1 MiB 넘게 출력하면 켜기 열은 링에서 밀려난다. 재생이 접두로 되살린다.
        let mut ring = ReplayRing::new(RING_BYTES);
        ring.push(b"\x1b[?2004hprompt\r\n");
        for _ in 0..(RING_BYTES / 1000 + 8) {
            ring.push(&[b'x'; 1000]);
        }
        assert!(!ring.snapshot().windows(8).any(|window| window == b"\x1b[?2004h"));
        assert!(ring.replay().starts_with(b"\x1b[?2004hxxxx"));
        // 나중에 끈 것은 되살리지 않는다.
        ring.push(b"\x1b[?2004l");
        for _ in 0..(RING_BYTES / 1000 + 8) {
            ring.push(&[b'y'; 1000]);
        }
        assert_eq!(ring.replay(), ring.snapshot());
    }

    #[test]
    fn test_replay_has_no_prefix_while_nothing_was_evicted() {
        let mut ring = ReplayRing::new(64);
        ring.push(b"\x1b[?2004hhello");
        assert_eq!(ring.replay(), b"\x1b[?2004hhello");
        // 가득 차기만 하고 밀려나지 않았다.
        let mut full = ReplayRing::new(5);
        full.push(b"\x1b[?25");
        assert_eq!(full.replay(), full.snapshot());
    }

    #[test]
    fn test_replay_modes_survive_chunk_boundaries_and_oversized_writes() {
        // 열이 밀려나는 경계에 걸쳐도, 한 번의 쓰기가 링보다 커도 모드를 놓치지 않는다.
        let mut ring = ReplayRing::new(16);
        ring.push(b"ab\x1b[?20");
        ring.push(b"04hcdefghijklmnopqrstuv");
        assert_eq!(ring.replay(), [b"\x1b[?2004h".as_slice(), &b"cdefghijklmnopqrstuv"[4..]].concat());
        let mut big = ReplayRing::new(8);
        big.push(b"\x1b[?1049hxxxxxxxxxxxxxxxxxxxx");
        assert_eq!(big.replay(), [b"\x1b[?1049h".as_slice(), b"xxxxxxxx"].concat());
    }

    #[test]
    fn test_replay_drops_the_tail_of_a_sequence_cut_by_the_ring_start() {
        // 링이 `ESC[?20`까지만 밀어내면 남은 `04h`는 모드 열의 꼬리다. 접두로 합치고 글자로 보이지 않게 뺀다.
        let mut ring = ReplayRing::new(8);
        ring.push(b"\x1b[?2004hrest");
        ring.push(b"12");
        assert_eq!(ring.snapshot(), b"4hrest12");
        assert_eq!(ring.replay(), b"\x1b[?2004hrest12");
    }

    #[test]
    fn test_c_d3a_ring_1_5_mb_of_korean_snapshot_is_clean() {
        const MIB: usize = 1 << 20;
        let mut ring = ReplayRing::new(MIB);
        let text = "한글 출력 줄 ";
        let mut written = String::new();
        while written.len() < MIB + MIB / 2 {
            written.push_str(text);
        }
        // 한 바퀴 도는 지점이 글자 중간에 오도록 고르지 않은 크기로 나눠 넣는다.
        for chunk in written.as_bytes().chunks(4093) {
            ring.push(chunk);
        }
        let snapshot = ring.snapshot();
        assert!(snapshot.len() <= MIB);
        // 올바른 UTF-8이면 스냅샷이 글자 경계에서 시작하고 끝에서 잘린 글자도 없다.
        let text_out = std::str::from_utf8(&snapshot).expect("snapshot must be valid UTF-8");
        // 스냅샷은 쓴 내용의 뒷부분이다. 중복이나 순서 뒤바뀜이 없다.
        assert!(written.ends_with(text_out));
    }
}
