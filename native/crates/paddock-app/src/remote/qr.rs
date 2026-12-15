//! 표준 QR 코드(ISO/IEC 18004, Byte 모드, 오류 정정 L, 버전 1~9) 순수 Rust 인코더.
//!
//! 외부 크레이트 없이 GPUI 사각형 격자로 QR을 그리기 위해 사용한다. 최대 230바이트 UTF-8(페어링 주소 약 80바이트에 넉넉)을 지원한다.
use std::fmt;

/// 흑백 모듈 정사각 격자. `modules[y * size + x]`가 `true`면 어두운 칸이다.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrMatrix {
    pub size: usize,
    pub modules: Vec<bool>,
}

impl QrMatrix {
    /// `(x, y)` 칸이 어두운가.
    pub fn is_dark(
        &self,
        x: usize,
        y: usize,
    ) -> bool {
        self.modules.get(y * self.size + x).copied().unwrap_or(false)
    }
}

/// 인코딩 실패.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QrError {
    TooLong,
}

impl fmt::Display for QrError {
    fn fmt(
        &self,
        f: &mut fmt::Formatter<'_>,
    ) -> fmt::Result {
        f.write_str("text is too long for a QR code")
    }
}

/// 버전 1~9 ECC Level L 규격표(ISO/IEC 18004 Table 9).
struct VersionSpec {
    version: usize,
    data_codewords: usize,
    ec_per_block: usize,
    blocks: usize,
    alignment: &'static [usize],
}

const SPECS: [VersionSpec; 9] = [
    VersionSpec { version: 1, data_codewords: 19, ec_per_block: 7, blocks: 1, alignment: &[] },
    VersionSpec { version: 2, data_codewords: 34, ec_per_block: 10, blocks: 1, alignment: &[6, 18] },
    VersionSpec { version: 3, data_codewords: 55, ec_per_block: 15, blocks: 1, alignment: &[6, 22] },
    VersionSpec { version: 4, data_codewords: 80, ec_per_block: 20, blocks: 1, alignment: &[6, 26] },
    VersionSpec { version: 5, data_codewords: 108, ec_per_block: 26, blocks: 1, alignment: &[6, 30] },
    VersionSpec { version: 6, data_codewords: 136, ec_per_block: 18, blocks: 2, alignment: &[6, 34] },
    VersionSpec { version: 7, data_codewords: 156, ec_per_block: 20, blocks: 2, alignment: &[6, 22, 38] },
    VersionSpec { version: 8, data_codewords: 194, ec_per_block: 24, blocks: 2, alignment: &[6, 24, 42] },
    VersionSpec { version: 9, data_codewords: 232, ec_per_block: 30, blocks: 2, alignment: &[6, 26, 46] },
];

/// UTF-8 문자열을 QR 격자로 인코딩한다.
pub fn encode(text: &str) -> Result<QrMatrix, QrError> {
    let bytes = text.as_bytes();
    // Byte 모드 헤더(4비트) + 길이(8비트) = 12비트 → 데이터 바이트는 최대 data_codewords - 2.
    let spec = SPECS.iter().find(|s| bytes.len() + 2 <= s.data_codewords).ok_or(QrError::TooLong)?;

    let data_codewords = build_data_codewords(bytes, spec.data_codewords);
    let interleaved = interleave_with_ec(&data_codewords, spec.blocks, spec.ec_per_block);

    let size = 17 + 4 * spec.version;
    let mut base = vec![false; size * size];
    let mut is_function = vec![false; size * size];

    place_function_patterns(&mut base, &mut is_function, size, spec);
    place_data_bits(&mut base, &is_function, size, &interleaved);

    // 8가지 마스크 중 패널티가 가장 낮은 마스크를 고른다.
    let mut best_modules = Vec::new();
    let mut best_penalty = u32::MAX;
    for mask in 0u8..8 {
        let mut candidate = base.clone();
        apply_mask(&mut candidate, &is_function, size, mask);
        write_format_bits(&mut candidate, size, mask);
        let penalty = penalty_score(&candidate, size);
        if penalty < best_penalty {
            best_penalty = penalty;
            best_modules = candidate;
        }
    }

    Ok(QrMatrix { size, modules: best_modules })
}

fn build_data_codewords(
    bytes: &[u8],
    capacity: usize,
) -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::with_capacity(capacity * 8);
    // Mode indicator: Byte = 0100
    push_bits(&mut bits, 0b0100, 4);
    // Character count indicator (Version 1..=9: 8 bits)
    push_bits(&mut bits, bytes.len() as u32, 8);
    for &b in bytes {
        push_bits(&mut bits, u32::from(b), 8);
    }
    // Terminator (up to 4 zero bits)
    let rem = (capacity * 8).saturating_sub(bits.len()).min(4);
    push_bits(&mut bits, 0, rem);
    // Pad to byte boundary
    while !bits.len().is_multiple_of(8) {
        bits.push(false);
    }
    let mut codewords: Vec<u8> = bits
        .as_chunks::<8>()
        .0
        .iter()
        .map(|chunk| chunk.iter().fold(0u8, |acc, &bit| (acc << 1) | u8::from(bit)))
        .collect();
    // Alternating pad bytes 0xEC, 0x11
    let pad = [0xECu8, 0x11u8];
    let mut idx = 0;
    while codewords.len() < capacity {
        codewords.push(pad[idx % 2]);
        idx += 1;
    }
    codewords
}

fn push_bits(
    out: &mut Vec<bool>,
    value: u32,
    count: usize,
) {
    for shift in (0..count).rev() {
        out.push(((value >> shift) & 1) != 0);
    }
}

fn interleave_with_ec(
    data: &[u8],
    blocks: usize,
    ec_len: usize,
) -> Vec<u8> {
    let block_len = data.len() / blocks;
    let generator = rs_generator(ec_len);
    let mut data_blocks: Vec<&[u8]> = Vec::with_capacity(blocks);
    let mut ec_blocks: Vec<Vec<u8>> = Vec::with_capacity(blocks);
    for b in 0..blocks {
        let slice = &data[b * block_len..(b + 1) * block_len];
        data_blocks.push(slice);
        ec_blocks.push(rs_remainder(slice, &generator));
    }
    let mut out = Vec::with_capacity(data.len() + blocks * ec_len);
    for i in 0..block_len {
        for blk in &data_blocks {
            out.push(blk[i]);
        }
    }
    for i in 0..ec_len {
        for ec in &ec_blocks {
            out.push(ec[i]);
        }
    }
    out
}

/// GF(256) 곱셈(원시 다항식 0x11D).
fn gf_mul(
    mut a: u8,
    mut b: u8,
) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1d;
        }
        b >>= 1;
    }
    p
}

/// Reed-Solomon 생성 다항식(최고차항 계수 1 제외, 길이 `degree`).
fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

/// 데이터 블록에 대한 Reed-Solomon 나머지(오류 정정 바이트).
fn rs_remainder(
    data: &[u8],
    generator: &[u8],
) -> Vec<u8> {
    let mut rem = vec![0u8; generator.len()];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.rotate_left(1);
        *rem.last_mut().unwrap() = 0;
        for (slot, &coeff) in rem.iter_mut().zip(generator.iter()) {
            *slot ^= gf_mul(coeff, factor);
        }
    }
    rem
}

fn set_fn(
    grid: &mut [bool],
    is_fn: &mut [bool],
    size: usize,
    x: usize,
    y: usize,
    dark: bool,
) {
    let idx = y * size + x;
    grid[idx] = dark;
    is_fn[idx] = true;
}

fn place_function_patterns(
    grid: &mut [bool],
    is_fn: &mut [bool],
    size: usize,
    spec: &VersionSpec,
) {
    // 1. 타이밍 패턴
    for i in 0..size {
        set_fn(grid, is_fn, size, 6, i, i % 2 == 0);
        set_fn(grid, is_fn, size, i, 6, i % 2 == 0);
    }

    // 2. 파인더 패턴(좌상·우상·좌하) + 1칸 분리대
    for &(ox, oy) in &[(0isize, 0isize), (size as isize - 7, 0), (0, size as isize - 7)] {
        for dy in -1isize..=7 {
            for dx in -1isize..=7 {
                let x = ox + dx;
                let y = oy + dy;
                if x < 0 || y < 0 || x >= size as isize || y >= size as isize {
                    continue;
                }
                let in_finder = (0..=6).contains(&dx) && (0..=6).contains(&dy);
                let dist = (dx - 3).abs().max((dy - 3).abs());
                let dark = in_finder && (dist != 2);
                set_fn(grid, is_fn, size, x as usize, y as usize, dark);
            }
        }
    }

    // 3. 정렬 패턴(Alignment)
    for &cy in spec.alignment {
        for &cx in spec.alignment {
            // 파인더 3곳과 겹치는 위치는 건너뛴다.
            let near_tl = cx < 9 && cy < 9;
            let near_tr = cx > size - 10 && cy < 9;
            let near_bl = cx < 9 && cy > size - 10;
            if near_tl || near_tr || near_bl {
                continue;
            }
            for dy in -2isize..=2 {
                for dx in -2isize..=2 {
                    let dist = dx.abs().max(dy.abs());
                    let dark = dist != 1;
                    set_fn(grid, is_fn, size, (cx as isize + dx) as usize, (cy as isize + dy) as usize, dark);
                }
            }
        }
    }

    // 4. 포맷 정보 자리 예약 + 고정 어두운 칸
    for i in 0..=8 {
        if i != 6 {
            set_fn(grid, is_fn, size, 8, i, false);
            set_fn(grid, is_fn, size, i, 8, false);
        }
    }
    for i in 0..8 {
        set_fn(grid, is_fn, size, size - 1 - i, 8, false);
    }
    for i in 0..7 {
        set_fn(grid, is_fn, size, 8, size - 1 - i, false);
    }
    set_fn(grid, is_fn, size, 8, size - 8, true);

    // 5. 버전 정보(Version 7 이상: 18비트 BCH)
    if spec.version >= 7 {
        let bits = version_info_bits(spec.version as u32);
        for i in 0..18 {
            let dark = ((bits >> i) & 1) != 0;
            let a = size - 11 + (i % 3);
            let b = i / 3;
            set_fn(grid, is_fn, size, a, b, dark);
            set_fn(grid, is_fn, size, b, a, dark);
        }
    }
}

fn place_data_bits(
    grid: &mut [bool],
    is_fn: &[bool],
    size: usize,
    codewords: &[u8],
) {
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut right = size as isize - 1;
    let mut upward = true;
    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for step in 0..size {
            let y = if upward { size - 1 - step } else { step };
            for col_off in 0..2 {
                let x = (right - col_off) as usize;
                let idx = y * size + x;
                if !is_fn[idx] {
                    let dark = if bit_idx < total_bits {
                        let byte = codewords[bit_idx / 8];
                        ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                    } else {
                        false
                    };
                    grid[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        right -= 2;
        upward = !upward;
    }
}

fn apply_mask(
    grid: &mut [bool],
    is_fn: &[bool],
    size: usize,
    mask: u8,
) {
    for y in 0..size {
        for x in 0..size {
            let idx = y * size + x;
            if is_fn[idx] {
                continue;
            }
            let invert = match mask {
                0 => (x + y) % 2 == 0,
                1 => y % 2 == 0,
                2 => x % 3 == 0,
                3 => (x + y) % 3 == 0,
                4 => (y / 2 + x / 3) % 2 == 0,
                5 => (x * y) % 2 + (x * y) % 3 == 0,
                6 => ((x * y) % 2 + (x * y) % 3) % 2 == 0,
                7 => ((x + y) % 2 + (x * y) % 3) % 2 == 0,
                _ => false,
            };
            if invert {
                grid[idx] = !grid[idx];
            }
        }
    }
}

/// ECC Level L(01) + 3비트 마스크 → 15비트 포맷 정보(ISO/IEC 18004 Annex C).
pub fn format_info_bits_l(mask: u8) -> u32 {
    let data = (0b01u32 << 3) | u32::from(mask & 7);
    let mut rem = data << 10;
    for bit in (10..=14).rev() {
        if ((rem >> bit) & 1) != 0 {
            rem ^= 0x537 << (bit - 10);
        }
    }
    ((data << 10) | rem) ^ 0x5412
}

/// 버전 7 이상 → 18비트 버전 정보(ISO/IEC 18004 Annex D).
pub fn version_info_bits(version: u32) -> u32 {
    let mut rem = version << 12;
    for bit in (12..=17).rev() {
        if ((rem >> bit) & 1) != 0 {
            rem ^= 0x1f25 << (bit - 12);
        }
    }
    (version << 12) | rem
}

fn write_format_bits(
    grid: &mut [bool],
    size: usize,
    mask: u8,
) {
    let bits = format_info_bits_l(mask);
    // 첫째 복사본(좌상 파인더 주변)
    let first_coords: [(usize, usize); 15] = [
        (8, 0),
        (8, 1),
        (8, 2),
        (8, 3),
        (8, 4),
        (8, 5),
        (8, 7),
        (8, 8),
        (7, 8),
        (5, 8),
        (4, 8),
        (3, 8),
        (2, 8),
        (1, 8),
        (0, 8),
    ];
    for (i, &(x, y)) in first_coords.iter().enumerate() {
        grid[y * size + x] = ((bits >> i) & 1) != 0;
    }
    // 둘째 복사본(우상·좌하)
    for i in 0..8 {
        grid[8 * size + (size - 1 - i)] = ((bits >> i) & 1) != 0;
    }
    for i in 8..15 {
        grid[(size - 15 + i) * size + 8] = ((bits >> i) & 1) != 0;
    }
}

fn penalty_score(
    grid: &[bool],
    size: usize,
) -> u32 {
    let mut score = 0u32;
    // Rule 1: 같은 색 5칸 이상 연속
    for y in 0..size {
        let mut run = 1u32;
        for x in 1..size {
            if grid[y * size + x] == grid[y * size + x - 1] {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    for x in 0..size {
        let mut run = 1u32;
        for y in 1..size {
            if grid[y * size + x] == grid[(y - 1) * size + x] {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    // Rule 2: 2x2 같은 색 블록
    for y in 0..(size - 1) {
        for x in 0..(size - 1) {
            let c = grid[y * size + x];
            if c == grid[y * size + x + 1] && c == grid[(y + 1) * size + x] && c == grid[(y + 1) * size + x + 1] {
                score += 3;
            }
        }
    }
    // Rule 4: 흑백 비율 편차
    let dark = grid.iter().filter(|&&b| b).count();
    let total = size * size;
    let percent = (dark * 100) / total;
    let diff = percent.abs_diff(50) / 5;
    score += (diff as u32) * 10;
    score
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_standard_bch_format_and_version_vectors() {
        // ISO/IEC 18004 Annex C/D 표준 검증값.
        assert_eq!(format_info_bits_l(0), 0x77c4);
        assert_eq!(format_info_bits_l(1), 0x72f3);
        assert_eq!(format_info_bits_l(7), 0x6976);
        assert_eq!(version_info_bits(7), 0x07c94);
        assert_eq!(version_info_bits(8), 0x085bc);
        assert_eq!(version_info_bits(9), 0x09a99);
    }

    #[test]
    fn test_encode_pairing_url_produces_valid_finder_and_timing() {
        let url = "https://youngjae-pc.tail8a21.ts.net:8443/#pair=0123456789abcdef0123456789abcdef";
        let qr = encode(url).unwrap();
        assert_eq!(qr.size, 37, "79-byte URL fits Version 5 (37x37)");
        // 좌상 파인더 외곽과 중심 확인
        assert!(qr.is_dark(0, 0));
        assert!(qr.is_dark(6, 0));
        assert!(qr.is_dark(3, 3));
        assert!(!qr.is_dark(1, 1));
        assert!(!qr.is_dark(7, 0));
        // 고정 어두운 칸 (8, size - 8)
        assert!(qr.is_dark(8, qr.size - 8));
        // 타이밍 패턴
        assert!(qr.is_dark(8, 6));
        assert!(!qr.is_dark(9, 6));
    }

    #[test]
    fn test_encode_version_7_and_too_long() {
        let long_url = format!("https://{}.tail.ts.net:8443/#pair={}", "a".repeat(90), "f".repeat(32));
        let qr = encode(&long_url).unwrap();
        assert!(qr.size >= 45);
        assert_eq!(encode(&"x".repeat(300)), Err(QrError::TooLong));
    }
}
