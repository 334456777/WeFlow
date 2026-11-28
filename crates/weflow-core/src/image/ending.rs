//! 按图片的结构读出图片本身的字节在哪里结束，判断解密后的 `.dat` 是含有完整的图片，
//! 还是像微信还在写入的文件那样在图片中间断开（#1112）。
//!
//! 只沿着结构走：JPEG 的标记和段长度、PNG 的块、GIF 的块、WebP 的 RIFF 大小。不解码，也不核对校验和。
//! 结尾之后的字节（动态照片附带的视频、填充）不属于图片，不会让图片算作不完整。

use super::ImageFormat;

/// 字节中是否有完整的图片。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ending {
    /// 图片在这个偏移处结束。
    At(usize),
    /// 字节在图片中间断开，或者在图片结束之前破坏了它的结构。
    CutShort,
    /// 不是 [`ImageFormat`] 中的格式（例如 WXGF 容器），这里不读它的结尾。
    Unknown,
}

/// `data` 中的图片在哪里结束。
pub fn of(data: &[u8]) -> Ending {
    let end = match ImageFormat::of(data) {
        Some(ImageFormat::Jpeg) => jpeg_end(data),
        Some(ImageFormat::Png) => png_end(data),
        Some(ImageFormat::Gif) => gif_end(data),
        Some(ImageFormat::Webp) => webp_end(data),
        None => return Ending::Unknown,
    };
    end.map_or(Ending::CutShort, Ending::At)
}

/// `data` 是否在图片中间断开，即 [`of`] 为 [`Ending::CutShort`]。以 EOI 标记结尾的 JPEG 和以 IEND 块结尾的 PNG
/// 不再沿结构走，直接视为完整（断开处碰巧落在这里的情况只有几万分之一）。
pub fn is_cut_short(data: &[u8]) -> bool {
    let closed = match ImageFormat::of(data) {
        Some(ImageFormat::Jpeg) => data.ends_with(&[0xFF, 0xD9]),
        Some(ImageFormat::Png) => data.ends_with(b"IEND\xAE\x42\x60\x82"),
        Some(ImageFormat::Gif | ImageFormat::Webp) | None => false,
    };
    !closed && of(data) == Ending::CutShort
}

/// JPEG 的 EOI 标记结束的位置。各段按长度跳过；熵编码数据一直到下一个不是填充零或重启标记的标记为止。
/// 应当是标记开头的位置上的字节一直跳到下一个 `FF`，与 libjpeg 的做法相同（`extraneous bytes before marker`）。
///
/// 第一段扫描之后只接受扫描之间可能出现的标记和结束图片的标记：在乱码中（微信写完之前就被解密的 `.dat` 的尾部），
/// 其他标记都视为结构被破坏；如果按乱码中的长度跳过它，会一直走到碰巧出现的 `FF D9`。
fn jpeg_end(d: &[u8]) -> Option<usize> {
    // 跳过 SOI
    let mut i = 2;
    let mut scanned = false;
    loop {
        i += memchr::memchr(0xFF, d.get(i..)?)?;
        // 标记代码之前的填充字节
        while *d.get(i)? == 0xFF {
            i += 1;
        }
        let code = d[i];
        i += 1;
        match code {
            0xD9 => return Some(i),
            // 熵编码数据之外的填充零、TEM 或重启标记：后面没有长度
            0x00 | 0x01 | 0xD0..=0xD7 if !scanned => continue,
            // 扫描之间可能出现的标记：DHT、SOS、DQT、DNL、DRI、APPn、COM
            0xC4 | 0xDA..=0xDD | 0xE0..=0xEF | 0xFE => {}
            _ if scanned => return None,
            _ => {}
        }
        let len = usize::from(u16::from_be_bytes([*d.get(i)?, *d.get(i + 1)?]));
        i = i
            .checked_add(len)
            .filter(|&next| len >= 2 && next <= d.len())?;
        if code == 0xDA {
            scanned = true;
            i = scan_end(d, i)?;
        }
    }
}

/// 从 `i` 开始的熵编码数据结束处的标记的 `FF` 所在的位置。
fn scan_end(d: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let ff = i + memchr::memchr(0xFF, d.get(i..)?)?;
        match *d.get(ff + 1)? {
            0x00 | 0xD0..=0xD7 => i = ff + 2,
            _ => return Some(ff),
        }
    }
}

/// PNG 的 IEND 块结束的位置：每个块依次是长度、类型、数据和 CRC。
fn png_end(d: &[u8]) -> Option<usize> {
    // 跳过签名
    let mut i = 8;
    loop {
        let len = u32::from_be_bytes(d.get(i..i + 4)?.try_into().ok()?);
        let next = usize::try_from(len)
            .ok()
            .and_then(|len| i.checked_add(12)?.checked_add(len))
            .filter(|&next| next <= d.len())?;
        if d.get(i + 4..i + 8)? == b"IEND" {
            return Some(next);
        }
        i = next;
    }
}

/// GIF 的结尾标记（`3B`）结束的位置：文件头和全局颜色表之后是扩展和图像，
/// 每个都是一串以空的子块结束的子块。
fn gif_end(d: &[u8]) -> Option<usize> {
    let mut i = 13 + colour_table_len(*d.get(10)?);
    loop {
        match *d.get(i)? {
            0x3B => return Some(i + 1),
            // 扩展引入符和标签
            0x21 => i = sub_blocks_end(d, i + 2)?,
            // 10 字节的图像描述符、局部颜色表、LZW 最小码长
            0x2C => i = sub_blocks_end(d, i + 10 + colour_table_len(*d.get(i + 9)?) + 1)?,
            _ => return None,
        }
    }
}

/// GIF 的打包字段描述的颜色表的字节数。
fn colour_table_len(flags: u8) -> usize {
    if flags & 0x80 == 0 {
        0
    } else {
        3 << ((flags & 0x07) + 1)
    }
}

/// 从 `i` 开始的一串 GIF 子块结束的位置。
fn sub_blocks_end(d: &[u8], mut i: usize) -> Option<usize> {
    loop {
        let len = usize::from(*d.get(i)?);
        i += 1 + len;
        if len == 0 {
            return Some(i);
        }
    }
}

/// WebP 的 RIFF 块按文件头给出的大小结束的位置。
fn webp_end(d: &[u8]) -> Option<usize> {
    let size = u32::from_le_bytes(d.get(4..8)?.try_into().ok()?);
    usize::try_from(size)
        .ok()
        .and_then(|size| size.checked_add(8))
        .filter(|&end| end <= d.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// 由 `jpeg-encoder` 写出的 `width` × `height` 的 JPEG，像素由 `seed` 生成。
    fn jpeg(width: u16, height: u16, seed: u8, progressive: bool, restart: u16) -> Vec<u8> {
        let pixels: Vec<u8> = (0..usize::from(width) * usize::from(height) * 3)
            .map(|i| {
                let i = u8::try_from(i % 251).expect("below 251");
                i.wrapping_mul(seed).wrapping_add(seed)
            })
            .collect();
        let mut out = Vec::new();
        let mut encoder = jpeg_encoder::Encoder::new(&mut out, 85);
        encoder.set_progressive(progressive);
        encoder.set_restart_interval(restart);
        encoder
            .encode(&pixels, width, height, jpeg_encoder::ColorType::Rgb)
            .expect("an encodable picture");
        out
    }

    /// 一行 `width` 个像素、分成 `chunks` 个 IDAT 块的 PNG（数据不是有效的 deflate 流：这里只沿着块走）。
    fn png(width: u32, chunks: usize) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        let mut chunk = |kind: &[u8], data: &[u8]| {
            out.extend_from_slice(&u32::try_from(data.len()).expect("small").to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            out.extend_from_slice(&[0; 4]);
        };
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&[0, 0, 0, 1, 8, 2, 0, 0, 0]);
        chunk(b"IHDR", &ihdr);
        for n in 0..chunks {
            chunk(
                b"IDAT",
                &vec![u8::try_from(n % 256).expect("below 256"); 40 + n],
            );
        }
        chunk(b"IEND", &[]);
        out
    }

    /// 有全局颜色表、一个注释扩展和 `frames` 幅图像的 GIF。
    fn gif(frames: usize) -> Vec<u8> {
        let mut out = b"GIF89a".to_vec();
        // 4 × 4，有 4 种颜色的全局颜色表
        out.extend_from_slice(&[4, 0, 4, 0, 0x81, 0, 0]);
        out.extend_from_slice(&[0; 12]);
        out.extend_from_slice(&[0x21, 0xFE, 3, b'a', b'b', b'c', 0]);
        for _ in 0..frames {
            out.extend_from_slice(&[0x2C, 0, 0, 0, 0, 4, 0, 4, 0, 0, 2, 3, 1, 2, 3, 2, 4, 5, 0]);
        }
        out.push(0x3B);
        out
    }

    fn webp(payload: usize) -> Vec<u8> {
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&u32::try_from(payload + 4).expect("small").to_le_bytes());
        out.extend_from_slice(b"WEBP");
        out.extend(std::iter::repeat_n(7, payload));
        out
    }

    #[test]
    fn a_whole_picture_ends_where_its_format_says() {
        for (name, picture) in [
            ("baseline", jpeg(33, 17, 3, false, 0)),
            ("progressive", jpeg(33, 17, 5, true, 0)),
            ("restarts", jpeg(64, 40, 7, false, 2)),
            ("png", png(5, 3)),
            ("gif", gif(2)),
            ("webp", webp(30)),
        ] {
            assert_eq!(of(&picture), Ending::At(picture.len()), "{name}");
        }
        assert_eq!(of(b"wxgf\x00\x01\x02\x03\x04\x05\x06\x07"), Ending::Unknown);
    }

    #[test]
    fn bytes_after_the_end_are_not_part_of_the_picture() {
        let picture = jpeg(16, 16, 9, false, 0);
        let mut with_video = picture.clone();
        with_video.extend_from_slice(b"\x00\x00\x00\x18ftypmp42 and the rest of a video");
        assert_eq!(of(&with_video), Ending::At(picture.len()));
        let mut padded = png(3, 1);
        let end = padded.len();
        padded.extend_from_slice(&[0; 100]);
        assert_eq!(of(&padded), Ending::At(end));
    }

    #[test]
    fn stray_bytes_between_jpeg_segments_are_skipped() {
        let picture = jpeg(16, 16, 11, false, 0);
        // 插在 `jpeg-encoder` 最先写出的 APP0 段之后
        let app0_end = 4 + usize::from(u16::from_be_bytes([picture[4], picture[5]]));
        let mut stray = picture[..app0_end].to_vec();
        stray.extend_from_slice(&[0, 0, 0x20]);
        stray.extend_from_slice(&picture[app0_end..]);
        assert_eq!(of(&stray), Ending::At(stray.len()));
    }

    /// 解密微信还在写入的 `.dat` 得到的数据：文件头称为 XOR 尾部的最后几个字节其实取自中间部分并经过异或，
    /// 所以图片真正的尾部缺失，由乱码代替。
    fn with_noise_tail(picture: &[u8], cut: usize, tail: usize, key: u8) -> Vec<u8> {
        let mut out = picture[..cut].to_vec();
        let start = out.len().saturating_sub(tail);
        for b in &mut out[start..] {
            *b ^= key;
        }
        out
    }

    #[test]
    fn a_picture_with_noise_for_its_tail_is_cut_short() {
        let picture = jpeg(48, 48, 13, false, 0);
        let cut = picture.len() * 2 / 3;
        assert_eq!(
            of(&with_noise_tail(&picture, cut, 64, 0x37)),
            Ending::CutShort
        );
    }

    proptest! {
        #![proptest_config(crate::property_cases(64))]

        #[test]
        fn any_prefix_of_a_picture_is_cut_short(
            width in 1u16..40,
            height in 1u16..40,
            seed in any::<u8>(),
            progressive in any::<bool>(),
            restart in 0u16..4,
            frames in 0usize..4,
            chunks in 0usize..4,
            cut in any::<prop::sample::Index>(),
        ) {
            for picture in [
                jpeg(width, height, seed, progressive, restart),
                png(u32::from(width), chunks),
                gif(frames),
                webp(usize::from(width)),
            ] {
                prop_assert_eq!(of(&picture), Ending::At(picture.len()));
                // 至少保留能区分格式的字节
                let cut = 12 + cut.index(picture.len() - 12);
                prop_assert_eq!(of(&picture[..cut]), Ending::CutShort, "cut at {} of {}", cut, picture.len());
            }
        }
    }
}
