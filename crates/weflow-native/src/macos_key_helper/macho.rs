//! 从已加载的 Mach-O 映像里找导入函数的桩（stub）地址。
//!
//! 微信的 arm64 代码经 `__stubs` 中的桩调用 CommonCrypto 的函数。桩对应哪个符号写在 `LC_DYSYMTAB`
//! 的间接符号表里，符号名在 `LC_SYMTAB` 的字符串表里；这里只读这些表和节头，不修改映像。
//! 映像没有符号表（例如只保留绑定信息）时找不到，调用方按扫描失败处理。

/// Mach-O 头的长度。
const HEADER: usize = 32;
/// 载入命令总长度的上限，与 `module_size` 相同。
const MAX_COMMANDS: usize = 0x10_0000;
/// 符号表、字符串表和间接符号表各自的上限，避免损坏的数据要求读出极大的表。
const MAX_SYMBOLS: usize = 1_000_000;
const MAX_STRINGS: usize = 0x10_0000;
const MAX_INDIRECT: usize = 1_000_000;
const LC_SEGMENT_64: u32 = 0x19;
const LC_SYMTAB: u32 = 0x2;
const LC_DYSYMTAB: u32 = 0xb;
const S_SYMBOL_STUBS: u32 = 0x8;
const INDIRECT_SYMBOL_LOCAL: u32 = 0x8000_0000;
const INDIRECT_SYMBOL_ABS: u32 = 0x4000_0000;
const MACH_MAGIC_64: u32 = 0xfeed_facf;
/// `__stubs` 中一条桩的长度：`ADRP`、`LDR`、`BR` 三条指令。
const STUB_LENGTH: usize = 12;
const MAX_STUB: u32 = 64;

/// `LC_SEGMENT_64` 中的一个段。
#[derive(Debug)]
struct Segment {
    vmaddr: u64,
    fileoff: u64,
    filesize: u64,
}

/// `LC_SEGMENT_64` 中的一个节。
#[derive(Debug)]
struct Section {
    addr: u64,
    size: u64,
    flags: u32,
    reserved1: u32,
    reserved2: u32,
}

/// 符号表和间接符号表的位置；两者都在 `LC_SYMTAB`、`LC_DYSYMTAB` 里。
#[derive(Debug)]
struct SymbolTables {
    symoff: u32,
    nsyms: u32,
    stroff: u32,
    strsize: u32,
    indirectoff: u32,
    nindirect: u32,
}

#[derive(Debug)]
struct Image {
    /// 头部所在段的 `vmaddr`，用于把段里的地址换算成运行时的地址。
    text_vmaddr: u64,
    segments: Vec<Segment>,
    sections: Vec<Section>,
    tables: Option<SymbolTables>,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(at..at.checked_add(4)?)?.try_into().ok()?,
    ))
}

fn qword(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(at..at.checked_add(8)?)?.try_into().ok()?,
    ))
}

/// 头之后的载入命令；`ncmds`、`sizeofcmds` 来自已经在 `bytes` 里读到的头。
fn parse_image(bytes: &[u8], ncmds: u32) -> Option<Image> {
    let mut segments = Vec::new();
    let mut sections = Vec::new();
    let mut symtab = None;
    let mut dysymtab = None;
    let mut at = 0usize;
    for _ in 0..ncmds {
        let command = word(bytes, at)?;
        let size = usize::try_from(word(bytes, at.checked_add(4)?)?).ok()?;
        if size < 8 || at.checked_add(size)? > bytes.len() {
            return None;
        }
        let body = bytes.get(at..at + size)?;
        match command {
            LC_SEGMENT_64 if size >= 72 => {
                let nsects = usize::try_from(word(body, 64)?).ok()?;
                if 72usize.checked_add(nsects.checked_mul(80)?)? > size {
                    return None;
                }
                segments.push(Segment {
                    vmaddr: qword(body, 24)?,
                    fileoff: qword(body, 40)?,
                    filesize: qword(body, 48)?,
                });
                for index in 0..nsects {
                    let section = body.get(72 + index * 80..)?;
                    sections.push(Section {
                        addr: qword(section, 32)?,
                        size: qword(section, 40)?,
                        flags: word(section, 64)?,
                        reserved1: word(section, 68)?,
                        reserved2: word(section, 72)?,
                    });
                }
            }
            LC_SYMTAB if size >= 24 => {
                symtab = Some((
                    word(body, 8)?,
                    word(body, 12)?,
                    word(body, 16)?,
                    word(body, 20)?,
                ));
            }
            LC_DYSYMTAB if size >= 64 => {
                dysymtab = Some((word(body, 56)?, word(body, 60)?));
            }
            _ => {}
        }
        at += size;
    }
    let text = segments
        .iter()
        .find(|segment| segment.fileoff == 0 && segment.filesize > 0)?;
    let tables = match (symtab, dysymtab) {
        (Some((symoff, nsyms, stroff, strsize)), Some((indirectoff, nindirect))) => {
            Some(SymbolTables {
                symoff,
                nsyms,
                stroff,
                strsize,
                indirectoff,
                nindirect,
            })
        }
        _ => None,
    };
    Some(Image {
        text_vmaddr: text.vmaddr,
        segments,
        sections,
        tables,
    })
}

/// 节里的地址（`vmaddr`）对应的运行时地址。
fn address_of_vmaddr(image: &Image, base: u64, vmaddr: u64) -> Option<u64> {
    base.checked_add(vmaddr.checked_sub(image.text_vmaddr)?)
}

/// 文件偏移处的数据在运行时的地址。
fn address_of_file_offset(image: &Image, base: u64, offset: u64, length: usize) -> Option<u64> {
    let length = u64::try_from(length).ok()?;
    let end = offset.checked_add(length)?;
    let segment = image.segments.iter().find(|segment| {
        offset >= segment.fileoff
            && segment
                .fileoff
                .checked_add(segment.filesize)
                .is_some_and(|segment_end| end <= segment_end)
    })?;
    base.checked_add(segment.vmaddr.checked_sub(image.text_vmaddr)?)?
        .checked_add(offset - segment.fileoff)
}

/// 从映像里读一段由文件偏移指出的数据。
fn read_at_offset(
    read: &mut impl FnMut(u64, usize) -> Option<Vec<u8>>,
    image: &Image,
    base: u64,
    offset: u32,
    length: usize,
) -> Option<Vec<u8>> {
    let address = address_of_file_offset(image, base, u64::from(offset), length)?;
    let bytes = read(address, length)?;
    (bytes.len() == length).then_some(bytes)
}

/// `symbols` 中第 `index` 个符号的名字。
fn symbol_name<'a>(symbols: &'a [u8], strings: &'a [u8], index: u32) -> Option<&'a str> {
    let at = usize::try_from(index).ok()?.checked_mul(16)?;
    let start = usize::try_from(word(symbols, at)?).ok()?;
    let rest = strings.get(start..)?;
    let end = rest.iter().position(|byte| *byte == 0)?;
    std::str::from_utf8(&rest[..end]).ok()
}

/// 符号名是否就是要找的导入函数；Mach-O 的符号名带下划线前缀，两种写法都接受。
fn is_wanted(found: &str, name: &str) -> bool {
    found == name || found.strip_prefix('_') == Some(name)
}

/// 桩开头的三条指令：`ADRP x16`、`LDR x16, [x16, #…]`、`BR x16`。
fn is_stub(bytes: &[u8]) -> bool {
    let (Some(adrp), Some(ldr), Some(br)) = (word(bytes, 0), word(bytes, 4), word(bytes, 8)) else {
        return false;
    };
    adrp & 0x9f00_001f == 0x9000_0010 && ldr & 0xffc0_03ff == 0xf940_0210 && br == 0xd61f_0200
}

/// 映像 `base` 中导入符号 `name` 的桩地址；`read` 从地址读出指定长度的字节。
///
/// 符号名可以带 Mach-O 的下划线前缀。映像没有符号表、没有这个符号的桩，或者读不到对应的表时为 `None`。
pub(super) fn import_stub(
    read: &mut impl FnMut(u64, usize) -> Option<Vec<u8>>,
    base: u64,
    name: &str,
) -> Option<u64> {
    let header = read(base, HEADER)?;
    if word(&header, 0)? != MACH_MAGIC_64 {
        return None;
    }
    let ncmds = word(&header, 16)?;
    let commands_length = usize::try_from(word(&header, 20)?).ok()?;
    if ncmds == 0 || commands_length == 0 || commands_length > MAX_COMMANDS {
        return None;
    }
    let commands = read(base.checked_add(HEADER as u64)?, commands_length)?;
    if commands.len() != commands_length {
        return None;
    }
    let image = parse_image(&commands, ncmds)?;
    let tables = image.tables.as_ref()?;
    if usize::try_from(tables.nsyms).ok()? > MAX_SYMBOLS
        || usize::try_from(tables.strsize).ok()? > MAX_STRINGS
        || usize::try_from(tables.nindirect).ok()? > MAX_INDIRECT
    {
        return None;
    }
    let symbols = read_at_offset(
        read,
        &image,
        base,
        tables.symoff,
        usize::try_from(tables.nsyms).ok()?.checked_mul(16)?,
    )?;
    let strings = read_at_offset(
        read,
        &image,
        base,
        tables.stroff,
        usize::try_from(tables.strsize).ok()?,
    )?;
    let indirect = read_at_offset(
        read,
        &image,
        base,
        tables.indirectoff,
        usize::try_from(tables.nindirect).ok()?.checked_mul(4)?,
    )?;
    for section in &image.sections {
        if section.flags & 0xff != S_SYMBOL_STUBS {
            continue;
        }
        let stub_size = section.reserved2;
        if stub_size == 0 || stub_size > MAX_STUB {
            continue;
        }
        let count = section.size / u64::from(stub_size);
        let first = usize::try_from(section.reserved1).ok()?;
        let section_address = address_of_vmaddr(&image, base, section.addr)?;
        for index in 0..count {
            let indirect_index = first.checked_add(usize::try_from(index).ok()?)?;
            let Some(symbol) = word(&indirect, indirect_index.checked_mul(4)?) else {
                break;
            };
            if symbol & (INDIRECT_SYMBOL_LOCAL | INDIRECT_SYMBOL_ABS) != 0 {
                continue;
            }
            let Some(found) = symbol_name(&symbols, &strings, symbol) else {
                continue;
            };
            if !is_wanted(found, name) {
                continue;
            }
            let stub = section_address.checked_add(index.checked_mul(u64::from(stub_size))?)?;
            if read(stub, STUB_LENGTH).is_some_and(|bytes| is_stub(&bytes)) {
                return Some(stub);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: u64 = 0x7fff_1234_0000;
    const NAME: &str = "CCKeyDerivationPBKDF";
    const MACHO_NAME: &str = "_CCKeyDerivationPBKDF";
    const STUB_SECTION: usize = 0x200;
    const LINKEDIT: u64 = 0x1000;
    const SYMTAB_OFFSET: usize = 0x300;
    const STRTAB_OFFSET: usize = 0x340;
    const INDIRECT_OFFSET: usize = 0x380;
    const LINKEDIT_OFFSET: usize = 0x300;
    const IMAGE_LENGTH: usize = 0x1100;

    fn put_word(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn put_qword(bytes: &mut [u8], at: usize, value: u64) {
        bytes[at..at + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn put_name(bytes: &mut [u8], at: usize, name: &str) {
        bytes[at..at + name.len()].copy_from_slice(name.as_bytes());
    }

    fn put_stub(bytes: &mut [u8], at: usize) {
        for (index, word) in [0xf001_7110_u32, 0xf941_0a10, 0xd61f_0200]
            .into_iter()
            .enumerate()
        {
            put_word(bytes, at + index * 4, word);
        }
    }

    /// 带一条 `__stubs` 的合成映像：两条桩，第二条是 `CCKeyDerivationPBKDF`。
    /// `__LINKEDIT` 的 `vmaddr` 与文件偏移不同，用来检查两者的换算。
    fn image(text_vmaddr: u64, stub_size: u32) -> Vec<u8> {
        let mut bytes = vec![0u8; IMAGE_LENGTH];
        let linkedit_vmaddr = text_vmaddr + LINKEDIT;
        let stub_section = u64::try_from(STUB_SECTION).unwrap();
        put_word(&mut bytes, 0, MACH_MAGIC_64);
        put_word(&mut bytes, 4, 0x0100_000c);
        put_word(&mut bytes, 12, 6);
        put_word(&mut bytes, 16, 4);
        put_word(&mut bytes, 20, 0x148);
        let mut at = HEADER;
        // __TEXT
        put_word(&mut bytes, at, LC_SEGMENT_64);
        put_word(&mut bytes, at + 4, 152);
        put_name(&mut bytes, at + 8, "__TEXT");
        put_qword(&mut bytes, at + 24, text_vmaddr);
        put_qword(&mut bytes, at + 32, LINKEDIT_OFFSET as u64);
        put_qword(&mut bytes, at + 40, 0);
        put_qword(&mut bytes, at + 48, LINKEDIT_OFFSET as u64);
        put_word(&mut bytes, at + 56, 5);
        put_word(&mut bytes, at + 60, 5);
        put_word(&mut bytes, at + 64, 1);
        put_name(&mut bytes, at + 72, "__stubs");
        put_name(&mut bytes, at + 88, "__TEXT");
        put_qword(&mut bytes, at + 72 + 32, text_vmaddr + stub_section);
        put_qword(&mut bytes, at + 72 + 40, u64::from(stub_size) * 2);
        put_word(
            &mut bytes,
            at + 72 + 48,
            u32::try_from(STUB_SECTION).unwrap(),
        );
        put_word(&mut bytes, at + 72 + 64, 0x8000_0408);
        put_word(&mut bytes, at + 72 + 72, stub_size);
        at += 152;
        // __LINKEDIT
        put_word(&mut bytes, at, LC_SEGMENT_64);
        put_word(&mut bytes, at + 4, 72);
        put_name(&mut bytes, at + 8, "__LINKEDIT");
        put_qword(&mut bytes, at + 24, linkedit_vmaddr);
        put_qword(&mut bytes, at + 32, 0x100);
        put_qword(&mut bytes, at + 40, LINKEDIT_OFFSET as u64);
        put_qword(&mut bytes, at + 48, 0x100);
        put_word(&mut bytes, at + 56, 1);
        put_word(&mut bytes, at + 60, 1);
        at += 72;
        // LC_SYMTAB
        put_word(&mut bytes, at, LC_SYMTAB);
        put_word(&mut bytes, at + 4, 24);
        put_word(&mut bytes, at + 8, u32::try_from(SYMTAB_OFFSET).unwrap());
        put_word(&mut bytes, at + 12, 2);
        put_word(&mut bytes, at + 16, u32::try_from(STRTAB_OFFSET).unwrap());
        put_word(&mut bytes, at + 20, 0x40);
        at += 24;
        // LC_DYSYMTAB，只填间接符号表的位置
        put_word(&mut bytes, at, LC_DYSYMTAB);
        put_word(&mut bytes, at + 4, 80);
        put_word(&mut bytes, at + 56, u32::try_from(INDIRECT_OFFSET).unwrap());
        put_word(&mut bytes, at + 60, 2);

        put_stub(&mut bytes, STUB_SECTION);
        put_stub(
            &mut bytes,
            STUB_SECTION + usize::try_from(stub_size).unwrap(),
        );
        // 两个 nlist_64：名字分别在字符串表的 1 和 11 处
        put_word(&mut bytes, SYMTAB_OFFSET, 1);
        put_word(&mut bytes, SYMTAB_OFFSET + 16, 11);
        put_name(&mut bytes, STRTAB_OFFSET + 1, "_not_this");
        put_name(&mut bytes, STRTAB_OFFSET + 11, MACHO_NAME);
        put_word(&mut bytes, INDIRECT_OFFSET, 0);
        put_word(&mut bytes, INDIRECT_OFFSET + 4, 1);
        bytes
    }

    /// 按生产环境的 `read`：运行时的 `__TEXT` 与文件偏移相同，`__LINKEDIT` 按段里的 `vmaddr`
    /// 换算成文件偏移。
    fn reader(image: &[u8]) -> impl FnMut(u64, usize) -> Option<Vec<u8>> + '_ {
        |address, length| {
            let vmaddr = address.checked_sub(BASE)?;
            let offset = if vmaddr < LINKEDIT {
                vmaddr
            } else {
                vmaddr
                    .checked_sub(LINKEDIT)?
                    .checked_add(LINKEDIT_OFFSET as u64)?
            };
            let start = usize::try_from(offset).ok()?;
            image
                .get(start..start.checked_add(length)?)
                .map(<[u8]>::to_vec)
        }
    }

    #[test]
    fn finds_the_stub_of_an_imported_symbol() {
        for text_vmaddr in [0, 0x1_0000_0000] {
            for stub_size in [12, 16] {
                let image = image(text_vmaddr, stub_size);
                let expected = BASE + u64::try_from(STUB_SECTION).unwrap() + u64::from(stub_size);
                for name in [NAME, MACHO_NAME] {
                    assert_eq!(
                        import_stub(&mut reader(&image), BASE, name),
                        Some(expected),
                        "{text_vmaddr:#x} {stub_size} {name}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_different_or_missing_symbol_has_no_stub() {
        let mut renamed = image(0, 12);
        put_name(&mut renamed, STRTAB_OFFSET + 11, "XCCKeyDerivationPBKDF");
        assert_eq!(import_stub(&mut reader(&renamed), BASE, NAME), None);

        let mut no_tables = image(0, 12);
        put_word(&mut no_tables, 16, 1); // 只有 __TEXT，没有符号表
        assert_eq!(import_stub(&mut reader(&no_tables), BASE, NAME), None);
    }

    #[test]
    fn rejects_local_and_absolute_indirect_symbols() {
        for flag in [INDIRECT_SYMBOL_LOCAL, INDIRECT_SYMBOL_ABS] {
            let mut image = image(0, 12);
            put_word(&mut image, INDIRECT_OFFSET + 4, flag | 1);
            assert_eq!(
                import_stub(&mut reader(&image), BASE, NAME),
                None,
                "{flag:#x}"
            );
        }
    }

    #[test]
    fn rejects_a_stub_that_does_not_load_and_jump() {
        let mut image = image(0, 12);
        put_word(&mut image, STUB_SECTION + 12, 0xd503_201f); // nop
        assert_eq!(import_stub(&mut reader(&image), BASE, NAME), None);
    }

    #[test]
    fn rejects_a_broken_header_or_command() {
        let mut bad_magic = image(0, 12);
        put_word(&mut bad_magic, 0, 0xfeed_facf_u32.swap_bytes());
        assert_eq!(import_stub(&mut reader(&bad_magic), BASE, NAME), None);

        let mut bad_size = image(0, 12);
        put_word(&mut bad_size, HEADER + 4, 4); // 第一条命令比命令头还短
        assert_eq!(import_stub(&mut reader(&bad_size), BASE, NAME), None);

        let mut too_long = image(0, 12);
        put_word(&mut too_long, 20, u32::try_from(MAX_COMMANDS).unwrap() + 4);
        assert_eq!(import_stub(&mut reader(&too_long), BASE, NAME), None);
    }
}
