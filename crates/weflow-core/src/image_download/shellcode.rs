//! 写进 `Weixin.dll`、让微信下载原图的机器码，与桌面版的 `img_helper.dll` 写入的相同。
//!
//! 钩子把目标函数开头的 13 个字节换成 `mov r10, <shellcode>; jmp r10`。shellcode 先保存寄存器，
//! 再检查下载的 clientid（第二个参数的 `+0x50` 字段，微信把它组成 `<会话 ID>_<时间戳>_<序号>`）
//! 是否以白名单中某个会话 ID 加 `_` 开头，是的话把 `+0xd0` 处的下载类型从 3 改成 2。
//! 然后执行被替换的 13 个字节，再跳回它们之后的指令。
//!
//! 相对跳转都是固定的：shellcode 的布局总是相同，白名单在 `+0x300`，原始字节在 `+0xb4`。
//! 运行时只填入原始字节和它们返回的地址。

/// shellcode 从开头到恢复寄存器为止的部分（之后用 NOP 填充到原始字节处），所有相对跳转都已算好。
///
/// 白名单是以 NUL 分隔、两个 NUL 结尾的会话 ID 列表。空白名单不匹配任何会话；clientid 以某一项开头，
/// 且紧接着的字符是 `_` 时匹配这一项，`_` 是微信在会话 ID 和 clientid 的其余部分之间加的分隔符。
const TEMPLATE: [u8; 0xb4] = [
    0x50, 0x53, 0x51, 0x52, 0x56, 0x57, 0x41, 0x50, 0x41, 0x51, 0x41, 0x52, 0x41, 0x53, 0x48, 0x81,
    0xfa, 0x00, 0x00, 0x01, 0x00, 0x72, 0x5e, 0x48, 0x8b, 0x72, 0x50, 0x48, 0x85, 0xf6, 0x74, 0x55,
    0x48, 0x8d, 0x1d, 0xd9, 0x02, 0x00, 0x00, 0x80, 0x3b, 0x00, 0x74, 0x49, 0x49, 0x89, 0xf1, 0x49,
    0x89, 0xda, 0x41, 0x8a, 0x02, 0x84, 0xc0, 0x74, 0x0d, 0x41, 0x38, 0x01, 0x75, 0x0e, 0x49, 0xff,
    0xc1, 0x49, 0xff, 0xc2, 0xeb, 0xec, 0x41, 0x80, 0x39, 0x5f, 0x74, 0x14, 0x80, 0x3b, 0x00, 0x74,
    0x05, 0x48, 0xff, 0xc3, 0xeb, 0xf6, 0x48, 0xff, 0xc3, 0x80, 0x3b, 0x00, 0x74, 0x17, 0xeb, 0xcc,
    0x8b, 0x82, 0xd0, 0x00, 0x00, 0x00, 0x83, 0xf8, 0x03, 0x75, 0x0a, 0xc7, 0x82, 0xd0, 0x00, 0x00,
    0x00, 0x02, 0x00, 0x00, 0x00, 0x41, 0x5b, 0x41, 0x5a, 0x41, 0x59, 0x41, 0x58, 0x5f, 0x5e, 0x5a,
    0x59, 0x5b, 0x58, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90, 0x90,
    0x90, 0x90, 0x90, 0x90,
];

/// 白名单在 shellcode 所在页面中的偏移。
pub const WHITELIST_OFFSET: usize = 0x300;

/// 替换目标函数开头 13 个字节的字节：`mov r10, <shellcode>; jmp r10`。
pub fn jump_to(shellcode: u64) -> [u8; 13] {
    let mut bytes = [0u8; 13];
    bytes[0] = 0x49;
    bytes[1] = 0xba;
    bytes[2..10].copy_from_slice(&shellcode.to_le_bytes());
    bytes[10] = 0x41;
    bytes[11] = 0xff;
    bytes[12] = 0xe2;
    bytes
}

/// `bytes` 开头由 [`jump_to`] 写出的跳转的目标地址；`bytes` 不以这样的跳转开头时为 `None`。
pub fn jump_target(bytes: &[u8]) -> Option<u64> {
    match bytes.get(..13)? {
        [0x49, 0xba, address @ .., 0x41, 0xff, 0xe2] => {
            Some(u64::from_le_bytes(address.try_into().ok()?))
        }
        _ => None,
    }
}

/// [`build`] 写出的代码的长度。
pub const LEN: usize = 0xcf;

/// [`build`] 写出的代码中保存被替换的字节的偏移。
const ORIGINAL_OFFSET: usize = 0xb4;

/// 被替换的字节之后跳回的指令：`jmp qword ptr [rip+0]`，紧接着是目标地址。
const JUMP_BACK: [u8; 6] = [0xff, 0x25, 0x00, 0x00, 0x00, 0x00];

/// 开头 13 个字节为 `original` 的目标函数的 shellcode：模板、这些字节，以及跳回 `target + 13` 的跳转。
pub fn build(original: &[u8; 13], target: u64) -> Vec<u8> {
    let mut code = Vec::with_capacity(LEN);
    code.extend_from_slice(&TEMPLATE);
    code.extend_from_slice(original);
    code.extend_from_slice(&JUMP_BACK);
    code.extend_from_slice(&(target + 13).to_le_bytes());
    code
}

/// [`original_bytes`] 最多穿过的叠在一起的钩子数。
const MOST_STACKED: usize = 16;

/// 从 shellcode 位于 `shellcode` 的钩子起，穿过它下面叠着的钩子，读出函数自己开头的 13 个字节（#809）：
/// 每个 shellcode 都保存了它替换的字节，即前一个钩子的跳转，一直到函数的开头（`push rbp`）。
/// `read(address)` 读出进程在 `address` 处的 [`LEN`] 个字节。某一层不是 [`build`] 为 `target` 写出的代码、
/// 读不了、超过 [`MOST_STACKED`] 层还没到底，或者到底时不以 `push rbp`（`0x55`）开头时为 `None`。
pub fn original_bytes(
    mut read: impl FnMut(u64) -> Option<Vec<u8>>,
    target: u64,
    mut shellcode: u64,
) -> Option<[u8; 13]> {
    for _ in 0..MOST_STACKED {
        let replaced = replaced_bytes(&read(shellcode)?, target)?;
        match jump_target(&replaced) {
            Some(below) => shellcode = below,
            None => return (replaced[0] == 0x55).then_some(replaced),
        }
    }
    None
}

/// 从钩子的 shellcode `code` 中读回它在 `target` 替换的 13 个字节：只有 `code` 正是 [`build`] 为 `target`
/// 写出的代码（模板相同，并跳回 `target + 13`）时才返回，其他程序的代码因此不会被误认（#809）。
pub fn replaced_bytes(code: &[u8], target: u64) -> Option<[u8; 13]> {
    let code = code.get(..LEN)?;
    if code[..ORIGINAL_OFFSET] != TEMPLATE
        || code[ORIGINAL_OFFSET + 13..ORIGINAL_OFFSET + 19] != JUMP_BACK
        || code[ORIGINAL_OFFSET + 19..] != (target + 13).to_le_bytes()
    {
        return None;
    }
    code[ORIGINAL_OFFSET..ORIGINAL_OFFSET + 13].try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shellcode_has_the_layout_the_hook_expects() {
        let code = build(&[0xcc; 13], 0x1_0000_0000);
        assert_eq!(code.len(), 0xcf);
        assert_eq!(&code[..2], &[0x50, 0x53]);
        // 白名单在 +0x300，由 +0x20 处的 lea 取得地址
        assert_eq!(
            &code[0x20..0x27],
            &[0x48, 0x8d, 0x1d, 0xd9, 0x02, 0x00, 0x00]
        );
        assert_eq!(0x20 + 7 + 0x2d9, WHITELIST_OFFSET);
        // 原始字节，然后是跳回 target + 13 的跳转
        assert_eq!(&code[0xb4..0xc1], &[0xcc; 13]);
        assert_eq!(&code[0xc1..0xc7], &[0xff, 0x25, 0x00, 0x00, 0x00, 0x00]);
        assert_eq!(&code[0xc7..0xcf], &0x1_0000_000d_u64.to_le_bytes());
    }

    #[test]
    fn jump_is_mov_r10_then_jmp_r10() {
        let bytes = jump_to(0x1234_5678_9abc_def0);
        assert_eq!(&bytes[..2], &[0x49, 0xba]);
        assert_eq!(&bytes[2..10], &0x1234_5678_9abc_def0_u64.to_le_bytes());
        assert_eq!(&bytes[10..], &[0x41, 0xff, 0xe2]);
    }

    #[test]
    fn a_jump_is_read_back() {
        assert_eq!(
            jump_target(&jump_to(0x1234_5678_9abc_def0)),
            Some(0x1234_5678_9abc_def0)
        );
        let mut longer = jump_to(0x55).to_vec();
        longer.extend_from_slice(&[0x90; 4]);
        assert_eq!(jump_target(&longer), Some(0x55));
        // 函数自己的开头、截断的跳转和别的跳转都不算
        let prologue = [
            0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x00, 0x03, 0x00, 0x00,
        ];
        assert_eq!(jump_target(&prologue), None);
        assert_eq!(jump_target(&jump_to(1)[..12]), None);
        let mut jmp_rax = jump_to(1);
        jmp_rax[12] = 0xe0;
        assert_eq!(jump_target(&jmp_rax), None);
    }

    #[test]
    fn the_replaced_bytes_are_read_back_from_a_hook_of_the_same_target() {
        let original = [
            0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x00, 0x03, 0x00, 0x00,
        ];
        let code = build(&original, 0x7ff8_1000);
        assert_eq!(code.len(), LEN);
        assert_eq!(replaced_bytes(&code, 0x7ff8_1000), Some(original));
        // 后面带着白名单所在的页面时也一样
        let mut page = code.clone();
        page.resize(0x400, 0);
        assert_eq!(replaced_bytes(&page, 0x7ff8_1000), Some(original));
        // 别的函数的钩子、别的代码，以及不够长的代码都不算
        assert_eq!(replaced_bytes(&code, 0x7ff8_2000), None);
        let mut other = code.clone();
        other[0] = 0xcc;
        assert_eq!(replaced_bytes(&other, 0x7ff8_1000), None);
        assert_eq!(replaced_bytes(&code[..LEN - 1], 0x7ff8_1000), None);
    }

    /// 叠在一起的钩子（真实的微信中出现过三层，#809）：函数自己的字节在最早装的那一层里。
    #[test]
    fn the_original_bytes_are_read_through_hooks_put_one_on_another() {
        let target = 0x7ff8_1000;
        let original = [
            0x55, 0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x81, 0xec, 0x00, 0x03, 0x00, 0x00,
        ];
        // 第一个钩子保存函数的字节，之后的每个钩子保存前一个钩子的跳转
        let mut pages = std::collections::HashMap::new();
        pages.insert(0x1_0000_u64, build(&original, target));
        pages.insert(0x2_0000, build(&jump_to(0x1_0000), target));
        pages.insert(0x3_0000, build(&jump_to(0x2_0000), target));
        let read = |pages: &std::collections::HashMap<u64, Vec<u8>>| {
            let pages = pages.clone();
            move |at: u64| pages.get(&at).cloned()
        };
        assert_eq!(
            original_bytes(read(&pages), target, 0x3_0000),
            Some(original)
        );
        assert_eq!(
            original_bytes(read(&pages), target, 0x1_0000),
            Some(original)
        );

        // 某一层不在了、属于别的函数或别的程序，以及形成循环时，都不返回
        let mut gone = pages.clone();
        gone.remove(&0x1_0000);
        assert_eq!(original_bytes(read(&gone), target, 0x3_0000), None);
        let mut elsewhere = pages.clone();
        elsewhere.insert(0x2_0000, build(&jump_to(0x1_0000), target + 0x40));
        assert_eq!(original_bytes(read(&elsewhere), target, 0x3_0000), None);
        let mut foreign = pages.clone();
        foreign.get_mut(&0x2_0000).unwrap()[0] = 0xcc;
        assert_eq!(original_bytes(read(&foreign), target, 0x3_0000), None);
        let mut looped = pages.clone();
        looped.insert(0x1_0000, build(&jump_to(0x3_0000), target));
        assert_eq!(original_bytes(read(&looped), target, 0x3_0000), None);
        // 第一个钩子保存的必须是函数的开头
        let mut not_a_start = pages;
        not_a_start.insert(0x1_0000, build(&[0x90; 13], target));
        assert_eq!(original_bytes(read(&not_a_start), target, 0x3_0000), None);
    }
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod run_tests {
    use super::*;
    use windows_sys::Win32::System::Memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
    };

    /// 对一个假的下载对象运行 shellcode，返回它留在 `+0xd0` 处的下载类型。
    fn run(whitelist: &[u8], conversation: Option<&[u8]>, download_type: u32) -> u32 {
        // SAFETY: 新分配的一页可执行内存，最后释放。
        let page = unsafe {
            VirtualAlloc(
                std::ptr::null(),
                0x1000,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_EXECUTE_READWRITE,
            )
        }
        .cast::<u8>();
        assert!(!page.is_null());
        // 供 shellcode 跳回的 `ret`
        // SAFETY: `page` 是 0x1000 字节的分配，`page + 0x800` 在其中。
        let ret = unsafe { page.add(0x800) };
        // SAFETY: `ret` 在分配的内存之内。
        unsafe { *ret = 0xc3 };
        let code = build(&[0x90; 13], ret as u64 - 13);
        // SAFETY: 页面有 0x1000 个字节，代码和白名单都放得下。
        unsafe {
            std::ptr::copy_nonoverlapping(code.as_ptr(), page, code.len());
            std::ptr::copy_nonoverlapping(
                whitelist.as_ptr(),
                page.add(WHITELIST_OFFSET),
                whitelist.len(),
            );
        }
        let mut object = [0u8; 0x200];
        // 会话 ID 是以 NUL 结尾的 C 字符串
        let id = conversation.map(|id| {
            let mut id = id.to_vec();
            id.push(0);
            id
        });
        if let Some(id) = &id {
            object[0x50..0x58].copy_from_slice(&(id.as_ptr() as u64).to_le_bytes());
        }
        object[0xd0..0xd4].copy_from_slice(&download_type.to_le_bytes());
        // SAFETY: 页面中是 shellcode；第二个参数是它读取的对象。
        let shellcode: extern "C" fn(*mut u8, *mut u8) = unsafe { std::mem::transmute(page) };
        shellcode(std::ptr::null_mut(), object.as_mut_ptr());
        let result = u32::from_le_bytes([object[0xd0], object[0xd1], object[0xd2], object[0xd3]]);
        // SAFETY: 页面是上面分配的，之后不再使用。
        unsafe { VirtualFree(page.cast(), 0, MEM_RELEASE) };
        result
    }

    #[test]
    fn a_whitelisted_conversation_gets_the_original() {
        // 微信把 clientid 组成 `<会话 ID>_<时间戳>_<序号>`
        assert_eq!(run(b"convA\0\0", Some(b"convA_1792635905_32675_3"), 3), 2);
        assert_eq!(run(b"convA\0convB\0\0", Some(b"convB_1_2_3"), 3), 2);
    }

    #[test]
    fn other_conversations_keep_their_download_type() {
        assert_eq!(run(b"convA\0\0", Some(b"convB_1_2_3"), 3), 3);
        assert_eq!(run(b"convA\0convB\0\0", Some(b"convC_1_2_3"), 3), 3);
        // 名单中的项后面必须紧跟 `_`，只是前缀不算
        assert_eq!(run(b"convA\0\0", Some(b"convAB_1_2_3"), 3), 3);
        assert_eq!(run(b"convAB\0\0", Some(b"convA_1_2_3"), 3), 3);
        // 只有会话 ID 的 clientid 也不匹配
        assert_eq!(run(b"convA\0\0", Some(b"convA"), 3), 3);
    }

    #[test]
    fn an_empty_whitelist_matches_nothing() {
        assert_eq!(run(b"\0\0", Some(b"convA_1_2_3"), 3), 3);
    }

    #[test]
    fn only_the_normal_download_type_is_changed() {
        assert_eq!(run(b"convA\0\0", Some(b"convA_1_2_3"), 2), 2);
        assert_eq!(run(b"convA\0\0", Some(b"convA_1_2_3"), 1), 1);
        assert_eq!(run(b"convA\0\0", None, 3), 3);
    }
}
