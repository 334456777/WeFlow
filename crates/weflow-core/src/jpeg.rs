//! 把平面排列的 YCbCr 或灰度采样写成基线 JPEG：WXGF 图片转换成的文件（[`crate::hevc`]）。
//!
//! 写出的文件与 `jpeg-encoder` 0.7 对同一图片、同一质量写出的逐字节相同：JFIF 文件头；JPEG 标准附录 K 的表，
//! 按 Independent JPEG Group（IJG）的软件的做法随质量缩放；IJG 的整数 DCT，即 `jfdctint.c`，
//! 源自 Loeffler、Ligtenberg 和 Moschytz 的算法（这部分基于 Independent JPEG Group 的工作，
//! this part is based on the work of the Independent JPEG Group）；用倒数做的量化；以及一次交错扫描。
//! 不同的是得到结果的方式：每个块直接从所在的平面读取，色度按图片本身的分辨率取块，
//! 而不是先把各行拉宽到亮度的宽度再重新采样；CPU 有 AVX2 时，一个块的 DCT 和量化同时处理八路；
//! 在 x86_64 上，霍夫曼编码要访问的非零系数一次找出 16 个。测试把写出的文件与 `jpeg-encoder` 写出的比较。

/// 一个平面的采样，已换成 8 位。
pub(crate) trait Plane {
    /// 横向和纵向的采样数。
    fn size(&self) -> (usize, usize);

    /// 把从第 `x` 列、第 `y` 行起的 8 × 8 个采样逐行减去 128 后写入 `out`。
    /// 超出平面的列和行重复最后一列、一行：块的起点可以在平面之外。
    fn block(&self, x: usize, y: usize, out: &mut [i16; 64]);
}

/// 图片的色度平面，以及亮度块相对色度块的采样倍数：4:2:0 为 `(2, 2)`，4:2:2 为 `(2, 1)`，4:4:4 为 `(1, 1)`。
pub(crate) struct Chroma<'a, P> {
    /// Cb 平面。
    pub(crate) cb: &'a P,
    /// Cr 平面。
    pub(crate) cr: &'a P,
    /// 一个 MCU 中横向和纵向的亮度块数。
    pub(crate) factors: (usize, usize),
}

/// 以质量 `quality`（1 到 100）写出亮度为 `luma` 的图片（没有 `chroma` 时为灰度）的 JPEG；
/// 尺寸无法写进 JPEG（没有采样，或者横向、纵向超过 65,535），或者色度的采样倍数不是上面三种之一时为 `None`。
pub(crate) fn encode<P: Plane>(
    luma: &P,
    chroma: Option<Chroma<'_, P>>,
    quality: u8,
) -> Option<Vec<u8>> {
    let (w, h) = luma.size();
    let (width, height) = (u16::try_from(w).ok()?, u16::try_from(h).ok()?);
    let (hs, vs) = chroma.as_ref().map_or((1, 1), |c| c.factors);
    if w == 0 || h == 0 || !matches!((hs, vs), (1 | 2, 1) | (2, 2)) {
        return None;
    }
    let tables = [
        Quant::new(&LUMA_QUANT, quality),
        Quant::new(&CHROMA_QUANT, quality),
    ];
    let huffman = [
        (
            Huffman::new(&LUMA_DC_LENGTHS, &DC_VALUES),
            Huffman::new(&LUMA_AC_LENGTHS, &LUMA_AC_VALUES),
        ),
        (
            Huffman::new(&CHROMA_DC_LENGTHS, &DC_VALUES),
            Huffman::new(&CHROMA_AC_LENGTHS, &CHROMA_AC_VALUES),
        ),
    ];
    let mut out = Writer::new(w * h / 2);
    out.headers(width, height, chroma.is_some().then_some((hs, vs)), &tables);

    let (mcu_w, mcu_h) = (8 * hs, 8 * vs);
    let mut prev_dc = [0i16; 3];
    let mut block = [0i16; 64];
    for my in 0..h.div_ceil(mcu_h) {
        for mx in 0..w.div_ceil(mcu_w) {
            for v in 0..vs {
                for u in 0..hs {
                    luma.block(mx * mcu_w + u * 8, my * mcu_h + v * 8, &mut block);
                    out.block(&block, &tables[0], &huffman[0], &mut prev_dc[0]);
                }
            }
            if let Some(c) = &chroma {
                for (plane, dc) in [c.cb, c.cr].into_iter().zip(&mut prev_dc[1..]) {
                    plane.block(mx * 8, my * 8, &mut block);
                    out.block(&block, &tables[1], &huffman[1], dc);
                }
            }
        }
    }
    Some(out.finish())
}

/// `ZIGZAG[i]`：之字形顺序中第 `i` 个系数在块中（逐行）的位置（图 A.6）。
const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// 把块（逐行）的系数按之字形顺序排列。[`ZIGZAG`] 展开来写，每个下标都是常量，
/// 所以每个系数只需一次读和一次写，不用读下标表，也没有循环。
fn zigzag(c: &[i16; 64]) -> [i16; 64] {
    macro_rules! gather {
        ($($i:literal)*) => { [$(c[$i]),*] };
    }
    gather!(
        0 1 8 16 9 2 3 10 17 24 32 25 18 11 4 5 12 19 26 33 40 48 41 34 27 20 13 6 7 14 21 28
        35 42 49 56 57 50 43 36 29 22 15 23 30 37 44 51 58 59 52 45 38 31 39 46 53 60 61 54 47 55 62 63
    )
}

/// 附录 K.1 的亮度量化表，逐行排列。
const LUMA_QUANT: [u16; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];

/// 附录 K.1 的色度量化表，逐行排列。
const CHROMA_QUANT: [u16; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// 附录 K.3 的霍夫曼表：1 到 16 位每种长度的码字数，以及它们编码的值。
const LUMA_DC_LENGTHS: [u8; 16] = [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0];
const CHROMA_DC_LENGTHS: [u8; 16] = [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0];
const DC_VALUES: [u8; 12] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
const LUMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d];
const LUMA_AC_VALUES: [u8; 162] = [
    0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61, 0x07,
    0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52, 0xd1, 0xf0,
    0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25, 0x26, 0x27, 0x28,
    0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49,
    0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68, 0x69,
    0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89,
    0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5,
    0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2,
    0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];
const CHROMA_AC_LENGTHS: [u8; 16] = [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77];
const CHROMA_AC_VALUES: [u8; 162] = [
    0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61, 0x71,
    0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33, 0x52, 0xf0,
    0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18, 0x19, 0x1a, 0x26,
    0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48,
    0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64, 0x65, 0x66, 0x67, 0x68,
    0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87,
    0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5,
    0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3,
    0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda,
    0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8,
    0xf9, 0xfa,
];

/// [`Quant`] 用来做除法的倒数的位数。
const RECIPROCAL_BITS: u32 = 15;

/// 某个质量下的量化表：写进文件的值，以及每个系数怎样除以这个值的八倍（DCT 得到的系数是实际的八倍）。
struct Quant {
    /// 写进文件的值，逐行排列。
    written: [u8; 64],
    reciprocals: [i32; 64],
    corrections: [i32; 64],
}

impl Quant {
    /// 按 IJG 的软件的做法把 `table` 缩放到质量 `quality`。
    fn new(table: &[u16; 64], quality: u8) -> Self {
        let quality = u32::from(quality.clamp(1, 100));
        let scale = if quality < 50 {
            5000 / quality
        } else {
            200 - quality * 2
        };
        let mut q = Self {
            written: [0; 64],
            reciprocals: [0; 64],
            corrections: [0; 64],
        };
        for (i, &v) in table.iter().enumerate() {
            let v = ((u32::from(v) * scale + 50) / 100).clamp(1, 255);
            q.written[i] = u8::try_from(v).unwrap_or(u8::MAX);
            (q.reciprocals[i], q.corrections[i]) = reciprocal(v << 3);
        }
        q
    }

    /// 量化块中（逐行的）第 `i` 个系数：乘以倒数，舍入到最近的倍数。
    fn quantize(&self, value: i16, i: usize) -> i16 {
        let v = i32::from(value);
        let q = ((v.abs() + self.corrections[i]) * self.reciprocals[i]) >> RECIPROCAL_BITS;
        #[expect(clippy::cast_possible_truncation, reason = "小于 2^15")]
        let q = q as i16;
        if v < 0 {
            -q
        } else {
            q
        }
    }
}

/// `divisor`（大于 1）的 [`RECIPROCAL_BITS`] 位倒数，以及乘以它之前要加的数，使乘积舍入到最近的整数。
fn reciprocal(divisor: u32) -> (i32, i32) {
    let (mut r, fraction) = (
        (1 << RECIPROCAL_BITS) / divisor,
        (1 << RECIPROCAL_BITS) % divisor,
    );
    let mut correction = divisor / 2;
    if fraction != 0 {
        if fraction <= correction {
            correction += 1;
        } else {
            r += 1;
        }
    }
    // 两者都小于 2^15
    (
        i32::try_from(r).unwrap_or(i32::MAX),
        i32::try_from(correction).unwrap_or(i32::MAX),
    )
}

/// 霍夫曼表的码字：每个值的（长度，码字）。
struct Huffman([(u8, u16); 256]);

impl Huffman {
    /// 按给出的各长度码字数 `lengths` 为 `values` 生成规范霍夫曼码（附录 C）。
    fn new(lengths: &[u8; 16], values: &[u8]) -> Self {
        let mut codes = [(0, 0); 256];
        let (mut code, mut k) = (0u16, 0);
        for (bits, &n) in (1u8..).zip(lengths) {
            for _ in 0..n {
                codes[usize::from(values[k])] = (bits, code);
                code += 1;
                k += 1;
            }
            code <<= 1;
        }
        Self(codes)
    }
}

/// 四个霍夫曼表按写出的顺序排列的表号、各长度的码字数和值。
const HUFFMAN_SEGMENTS: [(u8, &[u8; 16], &[u8]); 4] = [
    (0x00, &LUMA_DC_LENGTHS, &DC_VALUES),
    (0x10, &LUMA_AC_LENGTHS, &LUMA_AC_VALUES),
    (0x01, &CHROMA_DC_LENGTHS, &DC_VALUES),
    (0x11, &CHROMA_AC_LENGTHS, &CHROMA_AC_VALUES),
];

/// 正在写的文件：先是各段，然后逐位写熵编码的扫描数据。
struct Writer {
    out: Vec<u8>,
    /// 还没写出的位，即其中最低的 `bits` 位。
    pending: u64,
    bits: u32,
}

impl Writer {
    fn new(capacity: usize) -> Self {
        Self {
            out: Vec::with_capacity(capacity),
            pending: 0,
            bits: 0,
        }
    }

    fn marker(&mut self, marker: u8) {
        self.out.extend([0xff, marker]);
    }

    fn u16(&mut self, v: u16) {
        self.out.extend(v.to_be_bytes());
    }

    /// 扫描数据之前的所有内容：SOI、JFIF 文件头、SOF0、两张量化表、霍夫曼表和 SOS。
    /// `subsampling` 是彩色图片亮度的采样倍数，灰度为 `None`。
    fn headers(
        &mut self,
        width: u16,
        height: u16,
        subsampling: Option<(usize, usize)>,
        tables: &[Quant; 2],
    ) {
        self.marker(0xd8);
        // JFIF 1.02，没有密度单位，宽高比 1:1，没有缩略图
        self.marker(0xe0);
        self.out.extend([
            0x00, 0x10, b'J', b'F', b'I', b'F', 0x00, 0x01, 0x02, 0x00, 0x00, 0x01, 0x00, 0x01,
            0x00, 0x00,
        ]);
        // 每个分量的（ID，采样倍数，量化表和霍夫曼表的表号）
        let components: &[(u8, u8, u8)] = match subsampling {
            None => &[(0, 0x11, 0)],
            Some((2, 2)) => &[(0, 0x22, 0), (1, 0x11, 1), (2, 0x11, 1)],
            Some((2, _)) => &[(0, 0x21, 0), (1, 0x11, 1), (2, 0x11, 1)],
            Some(_) => &[(0, 0x11, 0), (1, 0x11, 1), (2, 0x11, 1)],
        };
        let count = u8::try_from(components.len()).unwrap_or(u8::MAX);
        self.marker(0xc0);
        self.u16(8 + 3 * u16::from(count));
        self.out.push(8);
        self.u16(height);
        self.u16(width);
        self.out.push(count);
        for &(id, factors, table) in components {
            self.out.extend([id, factors, table]);
        }
        for (dest, q) in (0u8..).zip(tables) {
            self.marker(0xdb);
            self.u16(67);
            self.out.push(dest);
            self.out.extend(ZIGZAG.map(|i| q.written[i]));
        }
        let segments = if components.len() == 1 { 2 } else { 4 };
        for (class, lengths, values) in &HUFFMAN_SEGMENTS[..segments] {
            self.marker(0xc4);
            // 2 + 1 + 16 + 最多 162 个值
            self.u16(u16::try_from(19 + values.len()).unwrap_or(u16::MAX));
            self.out.push(*class);
            self.out.extend_from_slice(*lengths);
            self.out.extend_from_slice(values);
        }
        self.marker(0xda);
        self.u16(6 + 2 * u16::from(count));
        self.out.push(count);
        for &(id, _, table) in components {
            self.out.extend([id, table << 4 | table]);
        }
        self.out.extend([0, 63, 0]);
    }

    /// 把 `value` 的最低 `size` 位（最多 32 位）追加到扫描数据，每个 `0xff` 字节后面补一个 0。
    #[inline]
    fn put(&mut self, value: u32, size: u32) {
        self.pending = self.pending << size | u64::from(value);
        self.bits += size;
        if self.bits >= 32 {
            self.bits -= 32;
            #[expect(clippy::cast_possible_truncation, reason = "要的就是这 32 位")]
            let word = (self.pending >> self.bits) as u32;
            // 值为 0xff 的字节：最高位为 1，加 1 后最高位变成 0
            if word & !word.wrapping_add(0x0101_0101) & 0x8080_8080 == 0 {
                self.out.extend(word.to_be_bytes());
            } else {
                self.stuffed(word);
            }
        }
    }

    /// 写出 [`Writer::put`] 的 32 位 `word`，其中有字节为 `0xff`：每个这样的字节后面补一个 0。
    /// 放在 `put` 之外，因为 `put` 在遍历每个系数的循环中，而几十个字中才有一个需要这样处理。
    #[cold]
    fn stuffed(&mut self, word: u32) {
        for byte in word.to_be_bytes() {
            self.out.push(byte);
            if byte == 0xff {
                self.out.push(0);
            }
        }
    }

    /// 用 `quant` 和分量的霍夫曼表（DC、AC）编码这个分量的一块采样（已减去 128）；
    /// `prev_dc` 是同一分量上一块的 DC 系数，编码后换成这一块的。
    fn block(
        &mut self,
        samples: &[i16; 64],
        quant: &Quant,
        (dc, ac): &(Huffman, Huffman),
        prev_dc: &mut i16,
    ) {
        let zz = zigzag(&dct_quantize(samples, quant));
        let diff = zz[0] - *prev_dc;
        *prev_dc = zz[0];
        let (size, bits) = magnitude(diff);
        let (len, code) = dc.0[usize::from(size)];
        self.put(
            u32::from(code) << size | u32::from(bits),
            u32::from(len) + u32::from(size),
        );
        // 从第一个开始的非零 AC 系数
        let mut nonzero = nonzero(&zz) & !1;
        let mut last = 0;
        while nonzero != 0 {
            let i = nonzero.trailing_zeros();
            nonzero &= nonzero - 1;
            let mut run = i - last - 1;
            while run > 15 {
                let (len, code) = ac.0[0xf0];
                self.put(u32::from(code), u32::from(len));
                run -= 16;
            }
            let (size, bits) = magnitude(zz[i as usize]);
            #[expect(
                clippy::cast_possible_truncation,
                reason = "游程小于 16，大小类别小于 16"
            )]
            let symbol = (run << 4) as u8 | size;
            let (len, code) = ac.0[usize::from(symbol)];
            self.put(
                u32::from(code) << size | u32::from(bits),
                u32::from(len) + u32::from(size),
            );
            last = i;
        }
        if last < 63 {
            let (len, code) = ac.0[0];
            self.put(u32::from(code), u32::from(len));
        }
    }

    /// 用 1 把扫描数据最后的几位补齐到整字节，再写 EOI。
    fn finish(mut self) -> Vec<u8> {
        let pad = (8 - self.bits % 8) % 8;
        self.put((1 << pad) - 1, pad);
        while self.bits >= 8 {
            self.bits -= 8;
            #[expect(clippy::cast_possible_truncation, reason = "一个字节")]
            let byte = (self.pending >> self.bits) as u8;
            self.out.push(byte);
            if byte == 0xff {
                self.out.push(0);
            }
        }
        self.marker(0xd9);
        self.out
    }
}

/// `zz[i]` 不为 0 时第 `i` 位为 1。
#[cfg(target_arch = "x86_64")]
fn nonzero(zz: &[i16; 64]) -> u64 {
    // SAFETY: SSE2 是 x86_64 的一部分，运行这段代码的每个 CPU 都有它。
    unsafe { nonzero_sse2(zz) }
}

/// 一次处理 16 个系数的 [`nonzero`]：与 0 比较，再收集各字节的最高位。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
fn nonzero_sse2(zz: &[i16; 64]) -> u64 {
    use std::arch::x86_64::{
        _mm_cmpeq_epi16, _mm_loadu_si128, _mm_movemask_epi8, _mm_packs_epi16, _mm_setzero_si128,
    };
    let zero = _mm_setzero_si128();
    let (sixteens, _) = zz.as_chunks::<16>();
    let mut mask = 0u64;
    for (k, sixteen) in sixteens.iter().enumerate() {
        let (low, high) = sixteen.split_at(8);
        // SAFETY: 每一半是 8 个 `i16`，正是一次非对齐加载读取的 16 个字节。
        let (low, high) = unsafe {
            (
                _mm_loadu_si128(low.as_ptr().cast()),
                _mm_loadu_si128(high.as_ptr().cast()),
            )
        };
        // 比较结果的每一路都是 0 或 -1，饱和打包后不变
        let zeros = _mm_packs_epi16(_mm_cmpeq_epi16(low, zero), _mm_cmpeq_epi16(high, zero));
        let zeros = _mm_movemask_epi8(zeros).cast_unsigned() & 0xffff;
        mask |= u64::from(!zeros & 0xffff) << (16 * k);
    }
    mask
}

/// `zz[i]` 不为 0 时第 `i` 位为 1。
#[cfg(not(target_arch = "x86_64"))]
fn nonzero(zz: &[i16; 64]) -> u64 {
    nonzero_each(zz)
}

/// 逐个系数计算的 [`nonzero`]。
#[cfg(any(test, not(target_arch = "x86_64")))]
fn nonzero_each(zz: &[i16; 64]) -> u64 {
    zz.iter()
        .enumerate()
        .fold(0u64, |m, (i, &v)| m | u64::from(v != 0) << i)
}

/// 系数的大小类别和编码用的位：值的低位；值为负时取值减 1 后的低位。
fn magnitude(v: i16) -> (u8, u16) {
    let size = 16 - v.unsigned_abs().leading_zeros();
    #[expect(clippy::cast_possible_truncation, reason = "最多为 16")]
    let size = size as u8;
    let mask = u16::try_from((1u32 << size) - 1).unwrap_or(u16::MAX);
    let bits = (v - i16::from(v < 0)).cast_unsigned() & mask;
    (size, bits)
}

/// `samples`（逐行）的 DCT，用 `quant` 量化，结果逐行排列。
fn dct_quantize(samples: &[i16; 64], quant: &Quant) -> [i16; 64] {
    #[cfg(target_arch = "x86_64")]
    if std::arch::is_x86_feature_detected!("avx2") {
        // SAFETY: CPU 有 AVX2，`avx2::dct_quantize` 是为它编译的
        return unsafe { avx2::dct_quantize(samples, quant) };
    }
    let mut coefficients = dct(samples);
    for (i, c) in coefficients.iter_mut().enumerate() {
        *c = quant.quantize(*c, i);
    }
    coefficients
}

/// 整数 DCT 的定点常数的位数（13 位）：`FIX_x` 是 `x * 2^13` 舍入后的值。
const CONST_BITS: i32 = 13;
/// 第一遍多保留的位数。
const PASS1_BITS: i32 = 2;
const FIX_0_298631336: i32 = 2446;
const FIX_0_390180644: i32 = 3196;
const FIX_0_541196100: i32 = 4433;
const FIX_0_765366865: i32 = 6270;
const FIX_0_899976223: i32 = 7373;
const FIX_1_175875602: i32 = 9633;
const FIX_1_501321110: i32 = 12299;
const FIX_1_847759065: i32 = 15137;
const FIX_1_961570560: i32 = 16069;
const FIX_2_053119869: i32 = 16819;
const FIX_2_562915447: i32 = 20995;
const FIX_3_072711026: i32 = 25172;

/// `x / 2^n`，正好一半时向上舍入。
fn descale(x: i32, n: i32) -> i32 {
    (x + (1 << (n - 1))) >> n
}

/// 对 8 个值 `s`（先是一行，再是一列）做一遍整数 DCT：做过乘法的输出缩小 `shift` 位，没做乘法的缩小
/// `even_shift` 位（`even_shift` 为负时放大）。
fn dct_1d(s: [i32; 8], shift: i32, even_shift: i32) -> [i32; 8] {
    let (tmp0, tmp7) = (s[0] + s[7], s[0] - s[7]);
    let (tmp1, tmp6) = (s[1] + s[6], s[1] - s[6]);
    let (tmp2, tmp5) = (s[2] + s[5], s[2] - s[5]);
    let (tmp3, tmp4) = (s[3] + s[4], s[3] - s[4]);
    let (tmp10, tmp13) = (tmp0 + tmp3, tmp0 - tmp3);
    let (tmp11, tmp12) = (tmp1 + tmp2, tmp1 - tmp2);
    let even = |x: i32| {
        if even_shift < 0 {
            x << -even_shift
        } else {
            descale(x, even_shift)
        }
    };
    let mut out = [0i32; 8];
    out[0] = even(tmp10 + tmp11);
    out[4] = even(tmp10 - tmp11);
    let z1 = (tmp12 + tmp13) * FIX_0_541196100;
    out[2] = descale(z1 + tmp13 * FIX_0_765366865, shift);
    out[6] = descale(z1 - tmp12 * FIX_1_847759065, shift);
    let (z1, z2, z3, z4) = (tmp4 + tmp7, tmp5 + tmp6, tmp4 + tmp6, tmp5 + tmp7);
    let z5 = (z3 + z4) * FIX_1_175875602;
    let (tmp4, tmp5) = (tmp4 * FIX_0_298631336, tmp5 * FIX_2_053119869);
    let (tmp6, tmp7) = (tmp6 * FIX_3_072711026, tmp7 * FIX_1_501321110);
    let (z1, z2) = (z1 * -FIX_0_899976223, z2 * -FIX_2_562915447);
    let z3 = z3 * -FIX_1_961570560 + z5;
    let z4 = z4 * -FIX_0_390180644 + z5;
    out[7] = descale(tmp4 + z1 + z3, shift);
    out[5] = descale(tmp5 + z2 + z4, shift);
    out[3] = descale(tmp6 + z2 + z3, shift);
    out[1] = descale(tmp7 + z1 + z4, shift);
    out
}

/// 一个块（逐行）的整数 DCT，系数是真正 DCT 的八倍。
fn dct(samples: &[i16; 64]) -> [i16; 64] {
    let mut rows = [[0i32; 8]; 8];
    for (r, row) in rows.iter_mut().enumerate() {
        let s = std::array::from_fn(|c| i32::from(samples[r * 8 + c]));
        *row = dct_1d(s, CONST_BITS - PASS1_BITS, -PASS1_BITS);
    }
    let mut out = [0i16; 64];
    for c in 0..8 {
        let column = dct_1d(
            std::array::from_fn(|r| rows[r][c]),
            CONST_BITS + PASS1_BITS,
            PASS1_BITS,
        );
        for (r, v) in column.into_iter().enumerate() {
            #[expect(clippy::cast_possible_truncation, reason = "8 位采样的结果小于 2^15")]
            let v = v as i16;
            out[r * 8 + c] = v;
        }
    }
    out
}

#[cfg(target_arch = "x86_64")]
mod avx2 {
    //! 八路并行的 [`super::dct_quantize`]：运算与 [`super::dct`] 和 [`super::Quant::quantize`] 完全相同，
    //! 一次处理八行或八列。

    use std::arch::x86_64::{
        __m256i, _mm256_abs_epi32, _mm256_add_epi32, _mm256_cvtepi16_epi32, _mm256_loadu_si256,
        _mm256_mullo_epi32, _mm256_packs_epi32, _mm256_permute2x128_si256,
        _mm256_permute4x64_epi64, _mm256_set1_epi32, _mm256_sign_epi32, _mm256_slli_epi32,
        _mm256_srai_epi32, _mm256_storeu_si256, _mm256_sub_epi32, _mm256_unpackhi_epi32,
        _mm256_unpackhi_epi64, _mm256_unpacklo_epi32, _mm256_unpacklo_epi64, _mm_loadu_si128,
    };

    use super::{
        Quant, CONST_BITS, FIX_0_298631336, FIX_0_390180644, FIX_0_541196100, FIX_0_765366865,
        FIX_0_899976223, FIX_1_175875602, FIX_1_501321110, FIX_1_847759065, FIX_1_961570560,
        FIX_2_053119869, FIX_2_562915447, FIX_3_072711026, PASS1_BITS, RECIPROCAL_BITS,
    };

    /// 每一路的 `x / 2^N`，正好一半时向上舍入。
    #[inline]
    #[target_feature(enable = "avx2")]
    fn descale<const N: i32>(x: __m256i) -> __m256i {
        _mm256_srai_epi32::<N>(_mm256_add_epi32(x, _mm256_set1_epi32(1 << (N - 1))))
    }

    /// 每一路乘以 `k`，保留乘积的低 32 位。
    #[inline]
    #[target_feature(enable = "avx2")]
    fn mul(x: __m256i, k: i32) -> __m256i {
        _mm256_mullo_epi32(x, _mm256_set1_epi32(k))
    }

    /// 转置 `v` 的 8 × 8 路：`v[i]` 的第 `j` 路变成 `v[j]` 的第 `i` 路。
    #[inline]
    #[target_feature(enable = "avx2")]
    fn transpose(v: [__m256i; 8]) -> [__m256i; 8] {
        let a0 = _mm256_unpacklo_epi32(v[0], v[1]);
        let a1 = _mm256_unpackhi_epi32(v[0], v[1]);
        let a2 = _mm256_unpacklo_epi32(v[2], v[3]);
        let a3 = _mm256_unpackhi_epi32(v[2], v[3]);
        let a4 = _mm256_unpacklo_epi32(v[4], v[5]);
        let a5 = _mm256_unpackhi_epi32(v[4], v[5]);
        let a6 = _mm256_unpacklo_epi32(v[6], v[7]);
        let a7 = _mm256_unpackhi_epi32(v[6], v[7]);
        let b0 = _mm256_unpacklo_epi64(a0, a2);
        let b1 = _mm256_unpackhi_epi64(a0, a2);
        let b2 = _mm256_unpacklo_epi64(a1, a3);
        let b3 = _mm256_unpackhi_epi64(a1, a3);
        let b4 = _mm256_unpacklo_epi64(a4, a6);
        let b5 = _mm256_unpackhi_epi64(a4, a6);
        let b6 = _mm256_unpacklo_epi64(a5, a7);
        let b7 = _mm256_unpackhi_epi64(a5, a7);
        [
            _mm256_permute2x128_si256::<0x20>(b0, b4),
            _mm256_permute2x128_si256::<0x20>(b1, b5),
            _mm256_permute2x128_si256::<0x20>(b2, b6),
            _mm256_permute2x128_si256::<0x20>(b3, b7),
            _mm256_permute2x128_si256::<0x31>(b0, b4),
            _mm256_permute2x128_si256::<0x31>(b1, b5),
            _mm256_permute2x128_si256::<0x31>(b2, b6),
            _mm256_permute2x128_si256::<0x31>(b3, b7),
        ]
    }

    /// 每一路的 [`super::dct_1d`]：`s[k]` 中是八行（或八列）各自的第 `k` 个值。
    /// `FIRST` 为 `true` 时是第一遍：偶数输出放大 [`PASS1_BITS`] 位，其余缩小 `CONST_BITS - PASS1_BITS` 位；
    /// 否则是第二遍：分别缩小 `PASS1_BITS` 位和 `CONST_BITS + PASS1_BITS` 位。
    #[inline]
    #[target_feature(enable = "avx2")]
    fn dct_1d<const FIRST: bool>(s: [__m256i; 8]) -> [__m256i; 8] {
        let add = _mm256_add_epi32;
        let sub = _mm256_sub_epi32;
        let odd = |x: __m256i| {
            if FIRST {
                descale::<{ CONST_BITS - PASS1_BITS }>(x)
            } else {
                descale::<{ CONST_BITS + PASS1_BITS }>(x)
            }
        };
        let even = |x: __m256i| {
            if FIRST {
                _mm256_slli_epi32::<PASS1_BITS>(x)
            } else {
                descale::<PASS1_BITS>(x)
            }
        };
        let (tmp0, tmp7) = (add(s[0], s[7]), sub(s[0], s[7]));
        let (tmp1, tmp6) = (add(s[1], s[6]), sub(s[1], s[6]));
        let (tmp2, tmp5) = (add(s[2], s[5]), sub(s[2], s[5]));
        let (tmp3, tmp4) = (add(s[3], s[4]), sub(s[3], s[4]));
        let (tmp10, tmp13) = (add(tmp0, tmp3), sub(tmp0, tmp3));
        let (tmp11, tmp12) = (add(tmp1, tmp2), sub(tmp1, tmp2));
        let z1 = mul(add(tmp12, tmp13), FIX_0_541196100);
        let out2 = odd(add(z1, mul(tmp13, FIX_0_765366865)));
        let out6 = odd(sub(z1, mul(tmp12, FIX_1_847759065)));
        let (z1, z2) = (add(tmp4, tmp7), add(tmp5, tmp6));
        let (z3, z4) = (add(tmp4, tmp6), add(tmp5, tmp7));
        let z5 = mul(add(z3, z4), FIX_1_175875602);
        let (tmp4, tmp5) = (mul(tmp4, FIX_0_298631336), mul(tmp5, FIX_2_053119869));
        let (tmp6, tmp7) = (mul(tmp6, FIX_3_072711026), mul(tmp7, FIX_1_501321110));
        let (z1, z2) = (mul(z1, -FIX_0_899976223), mul(z2, -FIX_2_562915447));
        let z3 = add(mul(z3, -FIX_1_961570560), z5);
        let z4 = add(mul(z4, -FIX_0_390180644), z5);
        [
            even(add(tmp10, tmp11)),
            odd(add(add(tmp7, z1), z4)),
            out2,
            odd(add(add(tmp6, z2), z3)),
            even(sub(tmp10, tmp11)),
            odd(add(add(tmp5, z2), z4)),
            out6,
            odd(add(add(tmp4, z1), z3)),
        ]
    }

    /// 用 AVX2 实现的 [`super::dct_quantize`]。
    #[target_feature(enable = "avx2")]
    pub(super) fn dct_quantize(samples: &[i16; 64], quant: &Quant) -> [i16; 64] {
        // 各行：`rows[r]` 的第 `c` 路是采样 `(r, c)`
        let rows: [__m256i; 8] = std::array::from_fn(|r| {
            // SAFETY: 第 `r` 行的 8 个采样都在 `samples` 中，加载不要求对齐
            _mm256_cvtepi16_epi32(unsafe { _mm_loadu_si128(samples[r * 8..].as_ptr().cast()) })
        });
        // 第一遍沿着每一行做：转置后的第 `c` 个向量中是每一行 `r` 的采样 `(r, c)`
        let pass1 = dct_1d::<true>(transpose(rows));
        // 第二遍沿着每一列做：结果 `out[r]` 的第 `c` 路是系数 `(r, c)`
        let out = dct_1d::<false>(transpose(pass1));
        let mut coefficients = [0i16; 64];
        for (r, pair) in out.as_chunks::<2>().0.iter().enumerate() {
            let quantized: [__m256i; 2] = std::array::from_fn(|k| {
                let at = (2 * r + k) * 8;
                // SAFETY: 每张表从 `at` 起的 8 个 `i32`，最多到 64 为止；加载不要求对齐
                let (reciprocal, correction) = unsafe {
                    (
                        _mm256_loadu_si256(quant.reciprocals[at..].as_ptr().cast()),
                        _mm256_loadu_si256(quant.corrections[at..].as_ptr().cast()),
                    )
                };
                let v = pair[k];
                let q = _mm256_srai_epi32::<{ RECIPROCAL_BITS.cast_signed() }>(_mm256_mullo_epi32(
                    _mm256_add_epi32(_mm256_abs_epi32(v), correction),
                    reciprocal,
                ));
                // 恢复系数的符号（0 仍是 0）
                _mm256_sign_epi32(q, v)
            });
            // 打包是在每个 128 位的半边内逐路进行的：把两行恢复成原来的顺序
            let packed = _mm256_permute4x64_epi64::<0b11_01_10_00>(_mm256_packs_epi32(
                quantized[0],
                quantized[1],
            ));
            // SAFETY: 从 `16 * r` 起的 16 个 `i16`，最多到 64 为止；存储不要求对齐
            unsafe { _mm256_storeu_si256(coefficients[16 * r..].as_mut_ptr().cast(), packed) };
        }
        coefficients
    }
}

#[cfg(test)]
mod tests;
