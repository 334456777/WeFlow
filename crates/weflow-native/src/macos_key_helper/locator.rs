//! 桌面版 `xkey_helper` 在微信的代码里寻找数据库密钥 sink 的规则，`platform` 找不到 `CCKeyDerivationPBKDF`
//! 的桩时用它们。
//!
//! 寻找锚点 `mov x3, x2; mov x2, x1`，后退 `0x10` 字节得到候选，
//! 只有它的六条指令和附近的一条无条件跳转都符合预期的形态时才接受；
//! 第二道更严格的检查读取窗口里每条 `B`、`BL` 的跳转目标（数据库 sink），它的开头四条与候选的相同。
//! 这个模块只做这些纯字节的检查，内存由 `platform` 提供。

/// 锚点 `mov x3, x2; mov x2, x1`，与桌面版搜索的字节相同。
pub(super) const ANCHOR: [u8; 8] = [0xe3, 0x03, 0x02, 0xaa, 0xe2, 0x03, 0x01, 0xaa];
const ANCHOR_BACK: u64 = 0x10;
const WINDOW: usize = 0x80;
const SINK_WINDOW: usize = 0x20;
const MOV_X3_X2: u32 = 0xaa02_03e3;
const MOV_X2_X1: u32 = 0xaa01_03e2;

/// `bytes` 开头的 `N` 条指令；不足 `N` 条（`N × 4` 字节）时为 `None`。
fn words<const N: usize>(bytes: &[u8]) -> Option<[u32; N]> {
    let (chunks, _) = bytes.as_chunks::<4>();
    Some(chunks.first_chunk::<N>()?.map(u32::from_le_bytes))
}

fn register(value: u32) -> u32 {
    value & 0x1f
}

/// `CBZ`（32 位或 64 位），不含 `CBNZ`。
fn is_cbz(word: u32) -> bool {
    word & 0x7f00_0000 == 0x3400_0000
}

/// 候选和 sink 共同的开头四条：`ADRP`、`LDR`、64 位的 `CBZ`、`BR`，用同一个寄存器。
fn guarded_jump([adrp, ldr, cbz, br]: [u32; 4]) -> bool {
    let key = register(adrp);
    adrp & 0x9f00_0000 == 0x9000_0000
        && ldr & 0xffc0_0000 == 0xf940_0000
        && is_cbz(cbz)
        && br & 0xffff_fc1f == 0xd61f_0000
        && register(ldr) == key
        && (ldr >> 5) & 0x1f == key
        && cbz & 0x8000_0000 != 0
        && register(cbz) == key
        && (br >> 5) & 0x1f == key
}

/// 候选处要求的六条指令（与桌面版相同）：`ADRP`、`LDR`、`CBZ`、`BR`、`mov x3, x2`、`mov x2, x1`，
/// 前四条用同一个寄存器，且从候选开始的 `0x80` 字节内有一条无条件的 `B`。
pub(super) fn initial_shape(bytes: &[u8]) -> bool {
    let Some(window @ [adrp, ldr, cbz, br, mov_x3, mov_x2, ..]) = words::<{ WINDOW / 4 }>(bytes)
    else {
        return false;
    };
    guarded_jump([adrp, ldr, cbz, br])
        && mov_x3 == MOV_X3_X2
        && mov_x2 == MOV_X2_X1
        && has_unconditional_branch(&window)
}

fn has_unconditional_branch(window: &[u32]) -> bool {
    window.iter().any(|word| word & 0xfc00_0000 == 0x1400_0000)
}

/// 数据库 sink 的形态：与候选相同的 `ADRP`、`LDR`、`CBZ`、`BR`，接着是 `cbz x0`、`cbz x2`、`cbz w3`，
/// 共读 `0x20` 字节。
pub(super) fn strict_sink(bytes: &[u8]) -> bool {
    let Some([adrp, ldr, cbz, br, x0, x2, w3, _]) = words::<{ SINK_WINDOW / 4 }>(bytes) else {
        return false;
    };
    guarded_jump([adrp, ldr, cbz, br])
        && [x0, x2, w3].into_iter().all(is_cbz)
        && x0 & 0x8000_001f == 0x8000_0000
        && x2 & 0x8000_001f == 0x8000_0002
        && w3 & 0x8000_001f == 0x0000_0003
}

/// 候选位于 `address` 时，它的 `0x80` 字节窗口中每条 `B`、`BL` 的跳转目标。
///
/// 目标以这条指令自己的地址为基准：候选地址加上它在窗口里的偏移，再加 `imm26 × 4`。
pub(super) fn branch_targets(bytes: &[u8], address: u64) -> Vec<u64> {
    let (chunks, _) = bytes.as_chunks::<4>();
    chunks
        .iter()
        .take(WINDOW / 4)
        .map(|chunk| u32::from_le_bytes(*chunk))
        .zip((0u64..).step_by(4))
        .filter(|(word, _)| word & 0x7c00_0000 == 0x1400_0000)
        .map(|(word, offset)| {
            let immediate = i64::from(((word & 0x03ff_ffff).cast_signed() << 6) >> 6);
            address
                .wrapping_add(offset)
                .wrapping_add_signed(immediate * 4)
        })
        .collect()
}

/// 锚点在 `bytes` 中的偏移；调用方再加上区域的起始地址。
pub(super) fn anchor_offsets(bytes: &[u8]) -> Vec<usize> {
    bytes
        .windows(ANCHOR.len())
        .enumerate()
        .filter_map(|(index, window)| (window == ANCHOR).then_some(index))
        .collect()
}

/// 位于 `anchor` 的锚点对应的候选地址：`anchor - 0x10`。
pub(super) fn candidate(anchor: u64) -> Option<u64> {
    anchor.checked_sub(ANCHOR_BACK)
}

/// 最接近 `module_base + known_rva` 的严格候选，与桌面版的选法相同。
pub(super) fn pick(candidates: &[u64], module_base: u64, known_rva: u64) -> Option<u64> {
    let wanted = module_base.wrapping_add(known_rva);
    candidates
        .iter()
        .copied()
        .min_by_key(|address| address.abs_diff(wanted))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ADRP_X0: u32 = 0x9000_0000;
    const LDR_X0_X0: u32 = 0xf940_0000;
    const CBZ_X0: u32 = 0xb400_0000;
    const BR_X0: u32 = 0xd61f_0000;
    const NOP: u32 = 0xd503_201f;
    /// 合成的代码所在的地址。
    const BASE: u64 = 0x1_0000_0000;

    fn put(word: u32, bytes: &mut Vec<u8>) {
        let at = bytes.len();
        bytes.extend_from_slice(&word.to_le_bytes());
        assert_eq!(at % 4, 0);
    }

    fn set(bytes: &mut [u8], at: usize, word: u32) {
        bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
    }

    /// 从 `from` 跳到 `to` 的 `B`（`link` 时为 `BL`）。
    fn branch(from: u64, to: u64, link: bool) -> u32 {
        let words = (to.cast_signed() - from.cast_signed()) / 4;
        let immediate = u32::try_from(words & 0x03ff_ffff).expect("26 位立即数");
        if link {
            0x9400_0000 | immediate
        } else {
            0x1400_0000 | immediate
        }
    }

    fn initial() -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [ADRP_X0, LDR_X0_X0, CBZ_X0, BR_X0, MOV_X3_X2, MOV_X2_X1] {
            put(word, &mut bytes);
        }
        put(0x1400_0001, &mut bytes); // b +4
        while bytes.len() < WINDOW {
            put(NOP, &mut bytes);
        }
        bytes
    }

    fn sink() -> Vec<u8> {
        let mut bytes = Vec::new();
        for word in [
            ADRP_X0,
            LDR_X0_X0,
            CBZ_X0,
            BR_X0,
            0xb400_0000, // cbz x0
            0xb400_0002, // cbz x2
            0x3400_0003, // cbz w3
            NOP,
        ] {
            put(word, &mut bytes);
        }
        bytes
    }

    /// 按 `platform::scan_module` 的步骤在一段位于 `base` 的代码里找严格的候选：
    /// 锚点、后退得到候选、初步的形态、窗口里的跳转目标、目标处的 sink。
    fn scan(code: &[u8], base: u64) -> Vec<u64> {
        let read = |address: u64, length: usize| {
            let start = usize::try_from(address.checked_sub(base)?).ok()?;
            code.get(start..start + length)
        };
        let mut strict = Vec::new();
        for anchor in anchor_offsets(code) {
            let Some(candidate) = candidate(base + anchor as u64) else {
                continue;
            };
            let Some(window) = read(candidate, WINDOW) else {
                continue;
            };
            if !initial_shape(window) {
                continue;
            }
            let found = branch_targets(window, candidate)
                .into_iter()
                .any(|target| read(target, SINK_WINDOW).is_some_and(strict_sink));
            if found {
                strict.push(candidate);
            }
        }
        strict
    }

    /// 一段 `0x200` 字节的代码：候选在 `0x40`，sink 在 `0x100`，其余是 `nop`；
    /// 候选窗口里第 `index` 条是跳到 sink 的 `branch`。
    fn module(index: usize, link: bool) -> Vec<u8> {
        const CANDIDATE: usize = 0x40;
        const SINK: usize = 0x100;
        let mut code = Vec::new();
        while code.len() < 0x200 {
            put(NOP, &mut code);
        }
        code[CANDIDATE..CANDIDATE + WINDOW].copy_from_slice(&initial());
        code[SINK..SINK + SINK_WINDOW].copy_from_slice(&sink());
        let from = BASE + (CANDIDATE + index * 4) as u64;
        set(
            &mut code,
            CANDIDATE + index * 4,
            branch(from, BASE + SINK as u64, link),
        );
        code
    }

    #[test]
    fn accepts_the_shape_the_original_accepted() {
        assert!(initial_shape(&initial()));
        let mut broken = initial();
        broken[3] ^= 0x80;
        assert!(!initial_shape(&broken));
        let mut broken = initial();
        broken[16] = 0;
        assert!(!initial_shape(&broken));
        assert!(!initial_shape(&initial()[..WINDOW - 4]), "short read");
    }

    #[test]
    fn requires_a_branch_in_the_window() {
        let mut bytes = initial();
        bytes[24..28].copy_from_slice(&0xd503_201fu32.to_le_bytes());
        assert!(!initial_shape(&bytes));
        bytes[24..28].copy_from_slice(&(0x1400_0000u32).to_le_bytes());
        assert!(initial_shape(&bytes));
    }

    #[test]
    fn accepts_the_sink_the_original_accepted() {
        assert!(strict_sink(&sink()));
        for index in 0..7 {
            let mut broken = sink();
            broken[index * 4] ^= 0x01;
            assert!(!strict_sink(&broken), "word {index}");
        }
        let mut broken = sink();
        set(&mut broken, 12, 0xd61f_0020); // br x1
        assert!(!strict_sink(&broken), "br register");
        let mut broken = sink();
        set(&mut broken, 12, CBZ_X0);
        assert!(!strict_sink(&broken), "the fourth word is a cbz");
        let mut broken = sink();
        set(&mut broken, 8, 0x3400_0000); // cbz w0
        assert!(!strict_sink(&broken), "32-bit cbz");
        let mut broken = sink();
        set(&mut broken, 24, 0x3500_0003); // cbnz w3
        assert!(!strict_sink(&broken), "cbnz w3");
        assert!(!strict_sink(&sink()[..SINK_WINDOW - 4]), "short read");
    }

    #[test]
    fn decodes_positive_and_negative_branch_offsets() {
        let mut bytes = vec![0; WINDOW];
        set(&mut bytes, 0, 0x1400_0001); // b +4，在 0x1000
        set(&mut bytes, 4, 0x17ff_ffff); // b -4，在 0x1004
        set(&mut bytes, 8, 0x9400_0002); // bl +8，在 0x1008
        set(&mut bytes, 12, 0x5400_0040); // b.eq +8，不算
        set(&mut bytes, 16, 0xb400_0040); // cbz x0, +8，不算
        assert_eq!(branch_targets(&bytes, 0x1000), vec![0x1004, 0x1000, 0x1010]);
    }

    #[test]
    fn branch_targets_are_relative_to_the_branch_itself() {
        // `initial()` 的 `b +4` 在窗口的 0x18 处。
        assert_eq!(branch_targets(&initial(), 0x1000), vec![0x101c]);
    }

    #[test]
    fn finds_the_sink_behind_a_b_or_a_bl() {
        // 第 6 条（0x18）是 B；第 6 条换成 BL 时窗口里就没有 B 了，所以 BL 放在第 7 条、保留 `b +4`。
        for (index, link) in [(6, false), (7, true), (31, false)] {
            assert_eq!(
                scan(&module(index, link), BASE),
                vec![BASE + 0x40],
                "branch at word {index}, link {link}"
            );
        }
    }

    #[test]
    fn rejects_a_candidate_whose_targets_are_not_a_sink() {
        let mut code = module(6, false);
        set(&mut code, 0x100 + 12, CBZ_X0);
        assert_eq!(scan(&code, BASE), Vec::<u64>::new());
    }

    #[test]
    fn finds_anchors_and_steps_back_sixteen_bytes() {
        let mut bytes = vec![0u8; 0x40];
        bytes[0x18..0x20].copy_from_slice(&ANCHOR);
        assert_eq!(anchor_offsets(&bytes), vec![0x18]);
        assert_eq!(candidate(0x1018), Some(0x1008));
        assert_eq!(candidate(0x8), None);
    }

    #[test]
    fn picks_the_candidate_closest_to_the_known_offset() {
        let candidates = [0x1000, 0x2200, 0x3100];
        assert_eq!(pick(&candidates, 0x1000, 0x1000), Some(0x2200));
        assert_eq!(pick(&candidates, 0x1000, 0), Some(0x1000));
        assert_eq!(pick(&[], 0x1000, 0), None);
    }
}
