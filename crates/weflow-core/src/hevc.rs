//! 在 Rust 中解码 WXGF 图片，按 ffmpeg 的 `mjpeg` 的写法写成 JPEG。
//!
//! WXGF 的 HEVC 码流的第一幅图像由 HEVC 静止图像解码器 `heic-rs` 解码：WXGF 图片是单幅帧内图像，
//! 几乎都是 Main Still Picture。JPEG 保持 YCbCr 平面原有的色度分辨率（4:2:0、4:2:2、4:4:4 或灰度），
//! 更深的采样（Main 10、Rext）舍入到 8 位，有限范围缩放到 JPEG 使用的完整范围。
//!
//! 在一个真实账号上，一个群的 1763 张 WXGF 解码出的采样与 ffmpeg 相同，整个账号的 5,668 张全部解码成功。
//! heic-rs 打了补丁（见工作区的 `Cargo.toml`），能解码 4:2:2 和 4:4:4 的帧内图像；
//! 它没有实现的范围扩展（Rext）编码工具交给第二个解码器 `rust_h265`。第一幅图像是帧间预测的，
//! 或者数据损坏时，返回 [`Unsupported`]，不转换这张图片。

use crate::jpeg;

/// JPEG 质量：与源图像的接近程度和 ffmpeg 的 `-q:v 2` 相当（在真实的 WXGF 图片上测得，文件约大四分之一）。
const JPEG_QUALITY: u8 = 92;

/// 这里允许一幅编码图像有的最多亮度采样数：HEVC 最高级别 6.2 的 `MaxLumaPs`，
/// 符合标准的码流不会有更大的图像（一个真实账号的 5,668 张 WXGF 中最大的一张有 1240 万个）。
/// 解码器在读取条带之前就分配整幅编码图像，而 SPS 可以声明多达 65535 × 65535 个采样，
/// 没有这个上限时，损坏的码流可能要求分配几十 GB 内存。
const MAX_LUMA_SAMPLES: u64 = 35_651_584;

/// HEVC 码流的第一幅图像不能在这里转成 JPEG 的原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unsupported {
    /// 码流中没有第一幅图像的条带。
    NoPicture,
    /// 缺少图像需要的参数集。
    ParameterSets,
    /// 编码图像大于 `MAX_LUMA_SAMPLES`。
    TooLarge,
    /// 采样的位深无法做成 JPEG（不在 8 到 16 位之间）。
    BitDepth(u8),
    /// 图像用了解码器没有实现的编码工具，值为解码器给出的工具名称（例如第一幅图像中的帧间预测）。
    Tool(&'static str),
    /// 码流不符合 HEVC 语法或者提前结束，即数据损坏。
    Damaged,
    /// 解码出的图像无法写成 JPEG。
    Jpeg,
}

impl Unsupported {
    /// 是否为码流损坏，而不是这里还不支持的格式的图像。
    pub fn is_damaged(self) -> bool {
        matches!(
            self,
            Self::NoPicture | Self::ParameterSets | Self::TooLarge | Self::Damaged
        )
    }
}

/// 用格式的术语写出原因的细节；是不是损坏由报错的其余部分说明。
impl std::fmt::Display for Unsupported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPicture => f.write_str("no picture"),
            Self::ParameterSets => f.write_str("a parameter set is missing"),
            Self::TooLarge => f.write_str("larger than any HEVC level allows"),
            Self::BitDepth(bits) => write!(f, "{bits}-bit samples"),
            Self::Tool(tool) => f.write_str(tool),
            Self::Damaged => f.write_str("broken HEVC bitstream"),
            Self::Jpeg => f.write_str("JPEG encoding"),
        }
    }
}

impl From<heic_rs::Error> for Unsupported {
    fn from(e: heic_rs::Error) -> Self {
        match e {
            heic_rs::Error::MissingParameterSet(_) => Self::ParameterSets,
            heic_rs::Error::Unsupported(tool) => Self::Tool(tool),
            // 解码器把损坏或过短的码流报告为 `Truncated` 或 `Malformed`；其他种类属于 HEIF 容器
            _ => Self::Damaged,
        }
    }
}

/// 把 Annex B 格式的 HEVC 码流的第一幅图像转成 JPEG；这里无法解码时为 `None`。
pub fn to_jpeg(hevc: &[u8]) -> Option<Vec<u8>> {
    decode_to_jpeg(hevc).ok()
}

/// 把 Annex B 格式的 HEVC 码流的第一幅图像转成 JPEG；这里无法解码时返回原因。
///
/// # Errors
///
/// [`Unsupported`] 给出原因：没有图像，图像是解码器或 JPEG 写出器不支持的，或者数据损坏。
pub fn decode_to_jpeg(hevc: &[u8]) -> Result<Vec<u8>, Unsupported> {
    let (sets, slices) = first_picture(hevc);
    if slices.is_empty() {
        return Err(Unsupported::NoPicture);
    }
    if largest_coded_picture(&sets).is_some_and(|samples| samples > MAX_LUMA_SAMPLES) {
        return Err(Unsupported::TooLarge);
    }
    let sps = sets.iter().rev().find(|u| nal_type(u) == 33);
    let signal = Signal {
        full_range: sps.and_then(|sps| sps_full_range(sps)).unwrap_or(false),
        chroma_bit_depth: sps.and_then(|sps| sps_chroma_bit_depth(sps)),
    };
    let still = match heic_rs::hevc::decode_still(&sets, &slices) {
        Ok(frame) => return encode(&Picture::of_heic(&frame, signal.chroma_bit_depth)?, signal),
        Err(e) => Unsupported::from(e),
    };
    // heic-rs 无法解码的图像（用了它没有实现的范围扩展编码工具，如 RDPCM 或扩展精度）再用 rust_h265 试一次，
    // 它实现了所有这些工具。只对 IRAP 图像这样做：其他图像会被视频解码器从它虚构的中灰参考帧预测出来，
    // 得到错误的图像而不是报错。
    if !(16..=23).contains(&nal_type(slices[0])) {
        return Err(still);
    }
    match decode_with_rust_h265(&sets, &slices) {
        Ok(frame) => encode(
            &Picture::of_rust_h265(&frame, signal.chroma_bit_depth)?,
            signal,
        ),
        // 第二个解码器说明了不支持的工具时用它的原因，否则用第一个解码器的原因
        Err(Unsupported::Tool(tool)) => Err(Unsupported::Tool(tool)),
        Err(_) => Err(still),
    }
}

/// 用 `rust_h265` 从参数集和条带解码第一幅图像。
fn decode_with_rust_h265(
    sets: &[&[u8]],
    slices: &[&[u8]],
) -> Result<rust_h265::Frame, Unsupported> {
    // 单线程解码，条带数据中的错误因此由送入该条带的那次调用返回
    let mut decoder = rust_h265::Decoder::new();
    for unit in sets.iter().chain(slices) {
        let nal = rust_h265::parse_nal(unit).ok_or(Unsupported::Damaged)?;
        decoder.decode_nal(&nal)?;
    }
    decoder.flush().ok_or(Unsupported::NoPicture)
}

impl From<rust_h265::DecodeError> for Unsupported {
    fn from(e: rust_h265::DecodeError) -> Self {
        match e {
            rust_h265::DecodeError::Unsupported(tool) => Self::Tool(tool),
            rust_h265::DecodeError::ResourceLimit(_) => Self::TooLarge,
            // 损坏或过短的码流，以及之后的版本新增的种类
            _ => Self::Damaged,
        }
    }
}

/// `hevc` 第一幅图像的 SPS 声明的最大编码图像的亮度采样数；没有可读的 SPS 时为 `None`。
pub fn coded_luma_samples(hevc: &[u8]) -> Option<u64> {
    largest_coded_picture(&first_picture(hevc).0)
}

/// `sets` 中各个 SPS 声明的最大编码图像的亮度采样数（解码器按 ID 选用其中一个；读不了的 SPS 留给解码器处理）。
fn largest_coded_picture(sets: &[&[u8]]) -> Option<u64> {
    sets.iter()
        .filter(|u| nal_type(u) == 33)
        .filter_map(|sps| {
            let size = SpsStart::read(&mut Bits::new(sps))?;
            Some(u64::from(size.width) * u64::from(size.height))
        })
        .max()
}

/// NAL 单元头中的 `nal_unit_type`。
fn nal_type(unit: &[u8]) -> u8 {
    (unit[0] >> 1) & 0x3f
}

/// Annex B 码流中的 NAL 单元，不含起始码，也不含单元末尾的零字节。
fn split_annexb(buf: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 && buf[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut units = Vec::with_capacity(starts.len());
    for (k, &start) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(buf.len(), |next| next - 3);
        while end > start && buf[end - 1] == 0 {
            end -= 1;
        }
        // 两个字节的 NAL 单元头之后至少还有一个字节，且禁止位为 0
        if end >= start + 3 && buf[start] & 0x80 == 0 {
            units.push(&buf[start..end]);
        }
    }
    units
}

/// 基本层（层 0）第一幅图像的（参数集，条带）。
fn first_picture(hevc: &[u8]) -> (Vec<&[u8]>, Vec<&[u8]>) {
    let (mut sets, mut slices) = (Vec::new(), Vec::new());
    for unit in split_annexb(hevc) {
        let layer = ((unit[0] & 1) << 5) | (unit[1] >> 3);
        if layer != 0 {
            continue;
        }
        match nal_type(unit) {
            0..=31 => {
                // first_slice_segment_in_pic_flag：下一幅图像开始了
                if !slices.is_empty() && unit[2] & 0x80 != 0 {
                    break;
                }
                slices.push(unit);
            }
            32..=34 if slices.is_empty() => sets.push(unit),
            _ => {}
        }
    }
    (sets, slices)
}

/// SPS 给出而解码出的帧没有的采样信息。
#[derive(Clone, Copy)]
struct Signal {
    full_range: bool,
    /// 读到时为 `BitDepthC`（帧只给出亮度的位深）。
    chroma_bit_depth: Option<u8>,
}

/// 图像的色度平面相对亮度平面的排列方式。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Mono,
    /// 一行、一列色度采样分别对应 `1 << y` 行、`1 << x` 列亮度采样，以 (x, y) 表示：
    /// 4:2:0 为 (1, 1)，4:2:2 为 (1, 0)，4:4:4 为 (0, 0)。
    Subsampled {
        x: u32,
        y: u32,
    },
}

impl Layout {
    /// `width` × `height` 的图像的色度平面大小。
    fn chroma_size(self, width: usize, height: usize) -> (usize, usize) {
        match self {
            Self::Mono => (0, 0),
            Self::Subsampled { x, y } => (width.div_ceil(1 << x), height.div_ceil(1 << y)),
        }
    }
}

/// 一个平面的采样，按各个解码器给出的位宽保存。
#[derive(Clone, Copy)]
enum Samples<'a> {
    U8(&'a [u8]),
    U16(&'a [u16]),
}

impl Samples<'_> {
    fn len(self) -> usize {
        match self {
            Self::U8(s) => s.len(),
            Self::U16(s) => s.len(),
        }
    }

    /// 把一个 `width` × `height`、行距为 `stride` 的平面中从第 `x` 列、第 `y` 行起的 8 × 8 个采样，经 `to8` 换成
    /// 8 位再减去 128，写入 `out`（见 [`jpeg::Plane::block`]：超出平面的列和行重复最后一列、一行）。
    fn block(
        self,
        shape: (usize, usize, usize),
        at: (usize, usize),
        to8: &To8,
        out: &mut [i16; 64],
    ) {
        /// 用 `level`（采样的 8 位值减去 128）实现的 [`Samples::block`]。
        fn fill<T: Copy>(
            s: &[T],
            (stride, width, height): (usize, usize, usize),
            (x, y): (usize, usize),
            out: &mut [i16; 64],
            level: impl Fn(T) -> i16,
        ) {
            if x + 8 <= width && y + 8 <= height {
                for (r, row) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                    let at = (y + r) * stride + x;
                    // 编码器沿着图像一个 MCU 接一个 MCU 地前进：编码这一块的同时，预先请求每一行后面的采样。
                    prefetch(
                        s.as_ptr()
                            .wrapping_add(at + PREFETCH_AHEAD / size_of::<T>()),
                    );
                    for (o, &v) in row.iter_mut().zip(&s[at..at + 8]) {
                        *o = level(v);
                    }
                }
            } else {
                for (r, row) in out.as_chunks_mut::<8>().0.iter_mut().enumerate() {
                    let at = (y + r).min(height - 1) * stride;
                    for (c, o) in row.iter_mut().enumerate() {
                        *o = level(s[at + (x + c).min(width - 1)]);
                    }
                }
            }
        }
        // 不查表时，编译器一次算出一行的 8 个采样。
        match (self, to8) {
            (Self::U8(s), To8::Same) => fill(s, shape, at, out, |v| i16::from(v) - 128),
            (Self::U16(s), To8::Same) => fill(s, shape, at, out, To8::same),
            (Self::U8(s), To8::Table(t)) => fill(s, shape, at, out, |v| To8::look_up(t, v.into())),
            (Self::U16(s), To8::Table(t)) => fill(s, shape, at, out, |v| To8::look_up(t, v)),
        }
    }
}

/// [`Samples::block`] 沿一行预先请求后面的块要读的采样时提前的字节数：一个缓存行。
/// 解码出的图像比缓存大，而处理器自己的预取跟不上一个 4:2:0 的 MCU 同时读取的 16 行或更多行。
const PREFETCH_AHEAD: usize = 64;

/// 请求处理器把 `p` 所在的缓存行读入缓存。
#[cfg(target_arch = "x86_64")]
fn prefetch<T>(p: *const T) {
    use std::arch::x86_64::{_mm_prefetch, _MM_HINT_T0};
    // SAFETY: 预取只是提示，不向程序读入任何数据：不论地址是什么都不会出错，所以 `p` 可以指向平面之外
    unsafe { _mm_prefetch::<_MM_HINT_T0>(p.cast()) }
}

/// 其他架构上交给处理器自己的预取。
#[cfg(not(target_arch = "x86_64"))]
fn prefetch<T>(_: *const T) {}

/// 解码出的图像，不论来自哪个解码器；各个平面已检查过，大小满足图像尺寸的需要。
struct Picture<'a> {
    width: u16,
    height: u16,
    layout: Layout,
    y: Samples<'a>,
    cb: Samples<'a>,
    cr: Samples<'a>,
    y_stride: usize,
    c_stride: usize,
    /// 亮度采样比 8 位多出的位数；`chroma_shift` 是色度采样的。
    luma_shift: u32,
    chroma_shift: u32,
}

impl<'a> Picture<'a> {
    /// heic-rs 解码出的帧。
    fn of_heic(
        f: &'a heic_rs::hevc::Frame,
        chroma_bit_depth: Option<u8>,
    ) -> Result<Self, Unsupported> {
        use heic_rs::hevc::ChromaFormat;
        let layout = match f.chroma {
            ChromaFormat::Monochrome => Layout::Mono,
            ChromaFormat::Yuv420 => Layout::Subsampled { x: 1, y: 1 },
            ChromaFormat::Yuv422 => Layout::Subsampled { x: 1, y: 0 },
            ChromaFormat::Yuv444 => Layout::Subsampled { x: 0, y: 0 },
        };
        Self::new(
            (f.width, f.height),
            layout,
            [Samples::U16(&f.y), Samples::U16(&f.cb), Samples::U16(&f.cr)],
            (f.y_stride as usize, f.c_stride as usize),
            (f.bit_depth, chroma_bit_depth),
        )
    }

    /// rust_h265 解码出的帧；色度格式不认识时为 [`Unsupported::Damaged`]。
    fn of_rust_h265(
        f: &'a rust_h265::Frame,
        chroma_bit_depth: Option<u8>,
    ) -> Result<Self, Unsupported> {
        let layout = match f.chroma_format_idc {
            0 => Layout::Mono,
            1 => Layout::Subsampled { x: 1, y: 1 },
            2 => Layout::Subsampled { x: 1, y: 0 },
            3 => Layout::Subsampled { x: 0, y: 0 },
            _ => return Err(Unsupported::Damaged),
        };
        let plane = |p: &'a rust_h265::PixelData| match p {
            rust_h265::PixelData::U8(s) => Samples::U8(s),
            rust_h265::PixelData::U16(s) => Samples::U16(s),
        };
        // 平面已经裁剪，行距就是宽度
        let (cw, _) = layout.chroma_size(f.width as usize, f.height as usize);
        Self::new(
            (f.width, f.height),
            layout,
            [plane(&f.y), plane(&f.u), plane(&f.v)],
            (f.width as usize, cw),
            (f.bit_depth, chroma_bit_depth),
        )
    }

    /// 检查位深和各个平面的大小后组成图像：位深不在 8 到 16 之间时为 [`Unsupported::BitDepth`]，
    /// 宽或高超过 65535 时为 [`Unsupported::Jpeg`]，尺寸为 0 或平面比图像需要的小时为 [`Unsupported::Damaged`]。
    fn new(
        (width, height): (u32, u32),
        layout: Layout,
        [y, cb, cr]: [Samples<'a>; 3],
        (y_stride, c_stride): (usize, usize),
        (luma_bits, chroma_bits): (u8, Option<u8>),
    ) -> Result<Self, Unsupported> {
        let shift = |bits: u8| {
            (8..=16)
                .contains(&bits)
                .then(|| u32::from(bits - 8))
                .ok_or(Unsupported::BitDepth(bits))
        };
        let luma_shift = shift(luma_bits)?;
        let chroma_shift = shift(chroma_bits.unwrap_or(luma_bits))?;
        let side = |v: u32| u16::try_from(v).map_err(|_| Unsupported::Jpeg);
        let (w, h) = (side(width)?, side(height)?);
        let (cw, ch) = layout.chroma_size(w.into(), h.into());
        let fits = |plane: Samples<'_>, stride: usize, (w, h): (usize, usize)| {
            h == 0 || (stride >= w && plane.len() >= stride * (h - 1) + w)
        };
        if w == 0
            || h == 0
            || !fits(y, y_stride, (w.into(), h.into()))
            || !fits(cb, c_stride, (cw, ch))
            || !fits(cr, c_stride, (cw, ch))
        {
            return Err(Unsupported::Damaged);
        }
        Ok(Self {
            width: w,
            height: h,
            layout,
            y,
            cb,
            cr,
            y_stride,
            c_stride,
            luma_shift,
            chroma_shift,
        })
    }
}

/// JPEG 编码器读取的图像的一个平面：直接从解码器的采样中逐块读取并换成 JPEG 的 8 位，
/// 不复制整幅图像，复制会让每个媒体线程每个像素多用三个字节。
struct PlaneOf<'a> {
    samples: Samples<'a>,
    /// 行距、宽和高：`(stride, width, height)`。
    shape: (usize, usize, usize),
    to8: &'a To8,
}

impl jpeg::Plane for PlaneOf<'_> {
    fn size(&self) -> (usize, usize) {
        (self.shape.1, self.shape.2)
    }

    fn block(&self, x: usize, y: usize, out: &mut [i16; 64]) {
        self.samples.block(self.shape, (x, y), self.to8, out);
    }
}

/// 平面的采样如何换成 JPEG 编码的值：[`to_8_bits`] 再减去 128（电平偏移）。
enum To8 {
    /// 完整范围的 8 位采样：8 位值就是它本身。
    Same,
    /// 该位深下每个值的编码值。查表而不是为图像的几百万个采样逐个计算（有限范围下每次计算都要做一次除法）。
    /// 超出位深的采样只出现在损坏的码流中，与最大的值一样按 255 处理。
    Table(Vec<i16>),
}

impl To8 {
    /// 比 8 位深 `shift` 位的采样的编码值。
    fn new(shift: u32, full_range: bool, range: (i32, i32, i32)) -> Self {
        if shift == 0 && full_range {
            return Self::Same;
        }
        let table = (0..=u16::MAX >> (8 - shift.min(8)))
            .map(|v| i16::from(to_8_bits(v, shift, full_range, range)) - 128)
            .collect();
        Self::Table(table)
    }

    /// 完整范围的 8 位采样 `v` 的编码值；大于 255 的采样（只出现在损坏的码流中）按 255 处理。
    fn same(v: u16) -> i16 {
        i16::from(u8::try_from(v).unwrap_or(u8::MAX)) - 128
    }

    /// 在 `table` 中查采样 `v` 的编码值；超出表的采样按 255 处理，即 127。
    fn look_up(table: &[i16], v: u16) -> i16 {
        table.get(usize::from(v)).copied().unwrap_or(127)
    }
}

/// 供 [`to_8_bits`] 使用的 8 位亮度有限范围：16 到 16 + 219。
const LUMA_RANGE: (i32, i32, i32) = (16, 219, 0);
/// 供 [`to_8_bits`] 使用的 8 位色度有限范围：以 128 为中心的 128 ± 112。
const CHROMA_RANGE: (i32, i32, i32) = (128, 224, 128);

/// 把比 8 位深 `shift` 位的采样换成完整范围的 8 位采样。完整范围的采样舍入到 8 位；
/// 有限范围的采样按 8 位下的 `(offset, range, centre)`（亮度为 16 到 16 + 219，中心为 0；
/// 色度为 128 ± 112，中心为 128）同时缩放到完整范围，做法与 ffmpeg 的 `mjpeg` 在 8 位下的相同。
fn to_8_bits(v: u16, shift: u32, full_range: bool, (offset, range, centre): (i32, i32, i32)) -> u8 {
    let v = i32::from(v);
    if full_range {
        return u8::try_from(((v + ((1 << shift) >> 1)) >> shift).clamp(0, 255)).unwrap_or(u8::MAX);
    }
    let range = range << shift;
    let scaled = ((v - (offset << shift)) * 255 + range / 2).div_euclid(range);
    u8::try_from((scaled + centre).clamp(0, 255)).unwrap_or(u8::MAX)
}

/// 把 `picture` 写成 JPEG，色度保持图像原有的分辨率。
fn encode(picture: &Picture<'_>, signal: Signal) -> Result<Vec<u8>, Unsupported> {
    let full = signal.full_range;
    let (luma_to8, chroma_to8) = (
        To8::new(picture.luma_shift, full, LUMA_RANGE),
        To8::new(picture.chroma_shift, full, CHROMA_RANGE),
    );
    let (w, h) = (usize::from(picture.width), usize::from(picture.height));
    let luma = PlaneOf {
        samples: picture.y,
        shape: (picture.y_stride, w, h),
        to8: &luma_to8,
    };
    let chroma_plane = |samples, (cw, ch)| PlaneOf {
        samples,
        shape: (picture.c_stride, cw, ch),
        to8: &chroma_to8,
    };
    let jpeg = match picture.layout {
        Layout::Mono => jpeg::encode(&luma, None, JPEG_QUALITY),
        Layout::Subsampled { x, y } => {
            let size = picture.layout.chroma_size(w, h);
            let (cb, cr) = (
                chroma_plane(picture.cb, size),
                chroma_plane(picture.cr, size),
            );
            let chroma = jpeg::Chroma {
                cb: &cb,
                cr: &cr,
                factors: (1 << x, 1 << y),
            };
            jpeg::encode(&luma, Some(chroma), JPEG_QUALITY)
        }
    };
    jpeg.ok_or(Unsupported::Jpeg)
}

/// 逐位读取 RBSP（已去掉防竞争字节，即 emulation prevention byte）。
struct Bits {
    data: Vec<u8>,
    pos: usize,
}

impl Bits {
    /// 去掉 NAL 单元 `unit` 中的防竞争字节，从头读起。
    fn new(unit: &[u8]) -> Self {
        let mut data = Vec::with_capacity(unit.len());
        let mut zeros = 0;
        for &b in unit {
            if zeros >= 2 && b == 3 {
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            data.push(b);
        }
        Self { data, pos: 0 }
    }

    /// 读 `n` 位无符号数（`u(n)`）；数据不够时为 `None`。
    fn u(&mut self, n: u32) -> Option<u32> {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = *self.data.get(self.pos / 8)?;
            v = (v << 1) | u32::from((byte >> (7 - self.pos % 8)) & 1);
            self.pos += 1;
        }
        Some(v)
    }

    /// 跳过 `n` 位；超出数据时为 `None`。
    fn skip(&mut self, n: usize) -> Option<()> {
        self.pos += n;
        (self.pos <= self.data.len() * 8).then_some(())
    }

    /// 读一位标志。
    fn flag(&mut self) -> Option<bool> {
        self.u(1).map(|v| v == 1)
    }

    /// 读无符号指数哥伦布码（`ue(v)`）；前导零超过 31 个或数据不够时为 `None`。
    fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while !self.flag()? {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        Some((1u32 << zeros) - 1 + self.u(zeros)?)
    }

    /// 读有符号指数哥伦布码（`se(v)`）。
    fn se(&mut self) -> Option<i64> {
        let k = i64::from(self.ue()?);
        Some(if k % 2 == 1 { (k + 1) / 2 } else { -(k / 2) })
    }
}

/// 序列参数集（SPS，H.265 7.3.2.2）中的 `video_full_range_flag`；没有 VUI 的视频信号类型或者无法解析时为 `None`。
/// 解码器自己读取 SPS，这里只是为了采样范围一路读到 VUI。
fn sps_full_range(sps: &[u8]) -> Option<bool> {
    let mut b = Bits::new(sps);
    let SpsStart {
        max_sub_layers_minus1,
        ..
    } = SpsStart::read(&mut b)?;
    if b.flag()? {
        for _ in 0..4 {
            b.ue()?; // 一致性窗口
        }
    }
    b.ue()?;
    b.ue()?; // 位深
             // log2_max_pic_order_cnt_lsb_minus4 最大为 12；损坏的 SPS 中可能是任何值
    let log2_max_poc_lsb = b.ue()?.checked_add(4)?;
    let first = if b.flag()? { 0 } else { max_sub_layers_minus1 };
    for _ in first..=max_sub_layers_minus1 {
        for _ in 0..3 {
            b.ue()?; // 每个子层的 max_dec_pic_buffering、max_num_reorder、max_latency_increase
        }
    }
    for _ in 0..6 {
        b.ue()?; // 编码块、变换块的大小和深度
    }
    if b.flag()? && b.flag()? {
        scaling_list_data(&mut b)?;
    }
    b.skip(2)?; // AMP 与 SAO 的标志
    if b.flag()? {
        b.skip(8)?; // PCM 采样的位深
        b.ue()?;
        b.ue()?;
        b.skip(1)?;
    }
    let sets = b.ue()?;
    if sets > 64 {
        return None;
    }
    let mut delta_pocs: Vec<u32> = Vec::with_capacity(sets as usize);
    for idx in 0..sets as usize {
        let n = st_ref_pic_set(&mut b, idx, &delta_pocs)?;
        delta_pocs.push(n);
    }
    if b.flag()? {
        for _ in 0..b.ue()? {
            b.skip(log2_max_poc_lsb as usize + 1)?; // lt_ref_pic_poc_lsb_sps 和 used_by_curr_pic_lt_sps_flag
        }
    }
    b.skip(2)?; // 时域 MVP 与强帧内平滑的标志
    if !b.flag()? {
        return None; // 没有 VUI
    }
    if b.flag()? && b.u(8)? == 255 {
        b.skip(32)?; // 宽高比：SAR 的宽和高
    }
    if b.flag()? {
        b.skip(1)?; // 过扫描：overscan_appropriate_flag
    }
    if !b.flag()? {
        return None; // 没有视频信号类型
    }
    b.skip(3)?; // 视频格式：video_format
    b.flag()
}

/// SPS（H.265 7.3.2.2）中到编码图像尺寸为止的部分。
struct SpsStart {
    max_sub_layers_minus1: u32,
    /// 宽：`pic_width_in_luma_samples`。
    width: u32,
    /// 高：`pic_height_in_luma_samples`。
    height: u32,
}

impl SpsStart {
    /// 从 NAL 单元头读到图像尺寸为止，`b` 停在尺寸之后。
    fn read(b: &mut Bits) -> Option<Self> {
        b.skip(16)?; // NAL 单元头
        b.skip(4)?; // 视频参数集 ID：sps_video_parameter_set_id
        let max_sub_layers_minus1 = b.u(3)?;
        b.skip(1)?;
        profile_tier_level(b, max_sub_layers_minus1)?;
        b.ue()?; // 序列参数集 ID：sps_seq_parameter_set_id
        if b.ue()? == 3 {
            b.skip(1)?; // 4:4:4 时的 separate_colour_plane_flag
        }
        let width = b.ue()?;
        let height = b.ue()?;
        Some(Self {
            max_sub_layers_minus1,
            width,
            height,
        })
    }
}

/// 序列参数集（H.265 7.3.2.2）中的 `BitDepthC`，可能与亮度的位深不同。
fn sps_chroma_bit_depth(sps: &[u8]) -> Option<u8> {
    let mut b = Bits::new(sps);
    SpsStart::read(&mut b)?;
    if b.flag()? {
        for _ in 0..4 {
            b.ue()?; // 一致性窗口
        }
    }
    b.ue()?; // 亮度位深：bit_depth_luma_minus8
    u8::try_from(b.ue()?).ok()?.checked_add(8)
}

/// 跳过 `profile_tier_level`（H.265 7.3.3）。
fn profile_tier_level(b: &mut Bits, max_sub_layers_minus1: u32) -> Option<()> {
    b.skip(88 + 8)?; // 总的档次信息（88 位）和 general_level_idc
    let mut present = Vec::new();
    for _ in 0..max_sub_layers_minus1 {
        present.push((b.flag()?, b.flag()?));
    }
    if max_sub_layers_minus1 > 0 {
        b.skip(2 * (8 - max_sub_layers_minus1 as usize))?;
    }
    for (profile, level) in present {
        if profile {
            b.skip(88)?;
        }
        if level {
            b.skip(8)?;
        }
    }
    Some(())
}

/// 跳过 `scaling_list_data`（H.265 7.3.4）。
fn scaling_list_data(b: &mut Bits) -> Option<()> {
    for size_id in 0..4u32 {
        let step = if size_id == 3 { 3 } else { 1 };
        for _ in (0..6).step_by(step) {
            if !b.flag()? {
                b.ue()?; // 预测矩阵：scaling_list_pred_matrix_id_delta
                continue;
            }
            if size_id > 1 {
                b.se()?; // 直流系数
            }
            for _ in 0..64.min(1 << (4 + (size_id << 1))) {
                b.se()?;
            }
        }
    }
    Some(())
}

/// 解析 SPS 中的 `st_ref_pic_set(idx)`，返回它的 `NumDeltaPocs`。
fn st_ref_pic_set(b: &mut Bits, idx: usize, delta_pocs: &[u32]) -> Option<u32> {
    if idx != 0 && b.flag()? {
        // inter_ref_pic_set_prediction_flag：从前一个集合预测（SPS 中没有 delta_idx）
        b.skip(1)?; // 符号：delta_rps_sign
        b.ue()?; // 绝对值：abs_delta_rps_minus1
        let mut n = 0;
        for _ in 0..=*delta_pocs.get(idx - 1)? {
            let used = b.flag()?;
            if used || b.flag()? {
                n += 1;
            }
        }
        return Some(n);
    }
    let (negative, positive) = (b.ue()?, b.ue()?);
    if negative > 16 || positive > 16 {
        return None;
    }
    for _ in 0..negative + positive {
        b.ue()?;
        b.skip(1)?;
    }
    Some(negative + positive)
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试中的值确定放得下，或者本来就要回绕"
)]
mod tests {
    use super::*;

    const FULL: &[u8] = include_bytes!("../testdata/wxgf/full_range.hevc");
    const LIMITED: &[u8] = include_bytes!("../testdata/wxgf/limited_range.hevc");

    fn sps(hevc: &[u8]) -> &[u8] {
        split_annexb(hevc)
            .into_iter()
            .find(|u| nal_type(u) == 33)
            .unwrap()
    }

    #[test]
    fn the_sample_range_is_read_from_the_vui() {
        assert_eq!(sps_full_range(sps(FULL)), Some(true));
        assert_eq!(sps_full_range(sps(LIMITED)), Some(false));
    }

    #[test]
    fn the_decoded_picture_is_ffmpegs() {
        // testdata/wxgf/*.yuv：ffmpeg 对同样的码流解码的结果（平面排列的 4:2:0，70x46）
        for (hevc, yuv) in [
            (FULL, &include_bytes!("../testdata/wxgf/full_range.yuv")[..]),
            (
                LIMITED,
                &include_bytes!("../testdata/wxgf/limited_range.yuv")[..],
            ),
        ] {
            let (sets, slices) = first_picture(hevc);
            let f = heic_rs::hevc::decode_still(&sets, &slices).unwrap();
            assert_eq!((f.width, f.height), (70, 46));
            let mut planar = Vec::new();
            for r in 0..46 {
                planar.extend(
                    f.y[r * f.y_stride as usize..][..70]
                        .iter()
                        .map(|v| *v as u8),
                );
            }
            for plane in [&f.cb, &f.cr] {
                for r in 0..23 {
                    planar.extend(
                        plane[r * f.c_stride as usize..][..35]
                            .iter()
                            .map(|v| *v as u8),
                    );
                }
            }
            assert_eq!(planar, yuv);
        }
    }

    /// 按 [`to_8_bits`] 算出的采样 `v` 的编码值。
    fn level_of(v: u16, (shift, full, range): (u32, bool, (i32, i32, i32))) -> i16 {
        i16::from(to_8_bits(v, shift, full, range)) - 128
    }

    /// 每种位深、两种范围、亮度和色度的组合。
    fn signals() -> impl Iterator<Item = (u32, bool, (i32, i32, i32))> {
        (0..=8).flat_map(|shift| {
            [false, true]
                .into_iter()
                .flat_map(move |full| [LUMA_RANGE, CHROMA_RANGE].map(|range| (shift, full, range)))
        })
    }

    #[test]
    fn every_sample_value_becomes_the_level_it_works_out_to() {
        // 全部 65,536 个值，每行 8 个：包括损坏的码流可能给出的超出位深的值
        let wide: Vec<u16> = (0..=u16::MAX).collect();
        let narrow: Vec<u8> = (0..=u8::MAX).collect();
        for signal in signals() {
            let to8 = To8::new(signal.0, signal.1, signal.2);
            for (samples, rows) in [
                (Samples::U16(&wide), wide.len() / 8),
                (Samples::U8(&narrow), narrow.len() / 8),
            ] {
                let mut out = [0; 64];
                for y in (0..rows).step_by(8) {
                    samples.block((8, 8, rows), (0, y), &to8, &mut out);
                    for (i, &level) in out.iter().enumerate() {
                        let v = u16::try_from(y * 8 + i).unwrap();
                        assert_eq!(level, level_of(v, signal), "{signal:?}, value {v}");
                    }
                }
            }
        }
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意大小和行距的平面上任意位置的块，不论在平面内还是跨过边缘，都是它覆盖的采样的编码值，
        /// 超出平面的部分重复平面的最后一列和最后一行。
        #[test]
        fn any_block_is_the_levels_of_the_samples_it_covers(
            (width, height) in (1usize..30, 1usize..30),
            pad in 0usize..5,
            (x, y) in (0usize..40, 0usize..40),
            signal in proptest::sample::select(signals().collect::<Vec<_>>()),
            seed in proptest::prelude::any::<u64>(),
            narrow in proptest::prelude::any::<bool>(),
        ) {
            use rand::{rngs::StdRng, RngExt, SeedableRng};
            let mut rng = StdRng::seed_from_u64(seed);
            let stride = width + pad;
            let len = stride * (height - 1) + width;
            // 大多在位深之内，偶尔有一个超出位深的采样
            let top = (256u32 << signal.0).min(1 << 16);
            let wide: Vec<u16> = (0..len)
                .map(|_| {
                    let limit = if rng.random_ratio(1, 16) { 1 << 16 } else { top };
                    u16::try_from(rng.random_range(0..limit)).unwrap()
                })
                .collect();
            let bytes: Vec<u8> = wide.iter().map(|&v| v as u8).collect();
            let (samples, value): (Samples<'_>, Box<dyn Fn(usize) -> u16>) = if narrow {
                (Samples::U8(&bytes), Box::new(|i| u16::from(bytes[i])))
            } else {
                (Samples::U16(&wide), Box::new(|i| wide[i]))
            };
            let mut out = [0; 64];
            samples.block((stride, width, height), (x, y), &To8::new(signal.0, signal.1, signal.2), &mut out);
            for r in 0..8 {
                for c in 0..8 {
                    let at = (y + r).min(height - 1) * stride + (x + c).min(width - 1);
                    proptest::prop_assert_eq!(out[r * 8 + c], level_of(value(at), signal), "row {}, column {}", r, c);
                }
            }
        }
    }

    #[test]
    fn a_jpeg_of_the_first_picture_in_the_full_range() {
        for (hevc, yuv, full) in [
            (
                FULL,
                &include_bytes!("../testdata/wxgf/full_range.yuv")[..],
                true,
            ),
            (
                LIMITED,
                &include_bytes!("../testdata/wxgf/limited_range.yuv")[..],
                false,
            ),
        ] {
            let jpg = to_jpeg(hevc).unwrap();
            assert_eq!(&jpg[..3], &[0xff, 0xd8, 0xff]);
            let mut d = jpeg_decoder::Decoder::new(&jpg[..]);
            let rgb = d.decode().unwrap();
            let info = d.info().unwrap();
            assert_eq!((info.width, info.height), (70, 46));
            // JPEG 显示的亮度就是源图像的亮度；源图像为有限范围时缩放到完整范围
            let mut err = 0f64;
            for i in 0..70 * 46 {
                let (r, g, b) = (
                    f64::from(rgb[i * 3]),
                    f64::from(rgb[i * 3 + 1]),
                    f64::from(rgb[i * 3 + 2]),
                );
                let shown = 0.299 * r + 0.587 * g + 0.114 * b;
                let src = f64::from(yuv[i]);
                let want = if full {
                    src
                } else {
                    (src - 16.0) * 255.0 / 219.0
                };
                err += (shown - want).abs();
            }
            assert!(
                err / (70.0 * 46.0) < 4.0,
                "mean luma error {}",
                err / 3220.0
            );
        }
    }

    /// 另一种排列或位深的码流（见 testdata/wxgf/README.md）。
    struct Sample {
        name: &'static str,
        hevc: &'static [u8],
        /// ffmpeg 解码它的结果。
        yuv: &'static [u8],
        bits: u32,
        /// 以 (x, y) 移位表示的色度子采样；灰度为 `None`。
        chroma: Option<(usize, usize)>,
        full: bool,
    }

    macro_rules! layout {
        ($name:literal, $bits:expr, $chroma:expr, $full:expr) => {
            Sample {
                name: $name,
                hevc: include_bytes!(concat!("../testdata/wxgf/", $name, ".hevc")),
                yuv: include_bytes!(concat!("../testdata/wxgf/", $name, ".yuv")),
                bits: $bits,
                chroma: $chroma,
                full: $full,
            }
        };
    }

    const SAMPLES: &[Sample] = &[
        layout!("full_range", 8, Some((1, 1)), true),
        layout!("limited_range", 8, Some((1, 1)), false),
        layout!("yuv420p10_full", 10, Some((1, 1)), true),
        layout!("yuv420p10_limited", 10, Some((1, 1)), false),
        layout!("yuv422p_full", 8, Some((1, 0)), true),
        layout!("yuv444p_limited", 8, Some((0, 0)), false),
        layout!("gray10_full", 10, None, true),
    ];

    /// 按 `(x, y)` 子采样的 70x46 图像的色度平面大小。
    fn chroma_size((x, y): (usize, usize)) -> (usize, usize) {
        (70usize.div_ceil(1 << x), 46usize.div_ceil(1 << y))
    }

    /// ffmpeg 解码 `l` 得到的平面：亮度，然后是 Cb 和 Cr（灰度时为空）。
    fn ffmpeg_planes(l: &Sample) -> [Vec<u16>; 3] {
        let samples: Vec<u16> = if l.bits > 8 {
            l.yuv
                .chunks(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect()
        } else {
            l.yuv.iter().map(|&b| u16::from(b)).collect()
        };
        let luma = 70 * 46;
        let Some(sub) = l.chroma else {
            assert_eq!(samples.len(), luma, "{}", l.name);
            return [samples, Vec::new(), Vec::new()];
        };
        let (w, h) = chroma_size(sub);
        let c = w * h;
        assert_eq!(samples.len(), luma + 2 * c, "{}", l.name);
        [
            samples[..luma].to_vec(),
            samples[luma..luma + c].to_vec(),
            samples[luma + c..].to_vec(),
        ]
    }

    /// `p` 的各个平面（逐行连接）及其亮度位深。
    fn planes_of(p: &Picture<'_>) -> ([Vec<u16>; 3], u32) {
        fn rows(plane: Samples<'_>, stride: usize, (w, h): (usize, usize)) -> Vec<u16> {
            (0..h)
                .flat_map(|r| -> Vec<u16> {
                    match plane {
                        Samples::U8(s) => s[r * stride..][..w].iter().map(|&v| v.into()).collect(),
                        Samples::U16(s) => s[r * stride..][..w].to_vec(),
                    }
                })
                .collect()
        }
        let size = (usize::from(p.width), usize::from(p.height));
        let c = p.layout.chroma_size(size.0, size.1);
        (
            [
                rows(p.y, p.y_stride, size),
                rows(p.cb, p.c_stride, c),
                rows(p.cr, p.c_stride, c),
            ],
            p.luma_shift + 8,
        )
    }

    /// heic-rs 解码 `hevc` 第一幅图像得到的平面及其亮度位深。
    fn decoded_planes(hevc: &[u8]) -> ([Vec<u16>; 3], u32) {
        let (sets, slices) = first_picture(hevc);
        let f = heic_rs::hevc::decode_still(&sets, &slices).unwrap();
        planes_of(&Picture::of_heic(&f, None).unwrap())
    }

    #[test]
    fn every_layout_and_bit_depth_decodes_to_ffmpegs_samples() {
        for l in SAMPLES {
            let (planes, bits) = decoded_planes(l.hevc);
            assert_eq!(bits, l.bits, "{}", l.name);
            assert_eq!(planes, ffmpeg_planes(l), "{}", l.name);
        }
    }

    /// 第二个解码器 `rust_h265` 对它能解码的排列（4:2:0 和 4:4:4）也给出与 ffmpeg 相同的采样。
    #[test]
    fn the_second_decoder_decodes_to_ffmpegs_samples() {
        for l in SAMPLES
            .iter()
            .filter(|l| matches!(l.chroma, Some((1, 1) | (0, 0))))
        {
            let (sets, slices) = first_picture(l.hevc);
            let f = decode_with_rust_h265(&sets, &slices)
                .unwrap_or_else(|e| panic!("{}: {e:?}", l.name));
            let (planes, bits) = planes_of(&Picture::of_rust_h265(&f, None).unwrap());
            assert_eq!(bits, l.bits, "{}", l.name);
            assert_eq!(planes, ffmpeg_planes(l), "{}", l.name);
        }
    }

    /// 每个样本的 JPEG 显示的都是源图像：亮度，以及按 JFIF 的公式从 RGB 读回的、保持源图像分辨率的色度，
    /// 两者都换成 8 位和完整范围后比较。
    #[test]
    fn every_layout_and_bit_depth_becomes_a_jpeg_of_the_source() {
        for l in SAMPLES {
            let jpg = decode_to_jpeg(l.hevc).unwrap_or_else(|e| panic!("{}: {e:?}", l.name));
            let mut d = jpeg_decoder::Decoder::new(&jpg[..]);
            let pixels = d.decode().unwrap();
            let info = d.info().unwrap();
            assert_eq!((info.width, info.height), (70, 46), "{}", l.name);
            let [y, cb, cr] = ffmpeg_planes(l);
            let scale = f64::from(1u32 << (l.bits - 8));
            let to8 = |v: u16, offset: f64, range: f64, centre: f64| {
                let v = f64::from(v) / scale;
                if l.full {
                    v
                } else {
                    (v - offset) * 255.0 / range + centre
                }
            };
            let (mut luma_err, mut chroma_err) = (0f64, 0f64);
            for r in 0..46 {
                for c in 0..70 {
                    let i = r * 70 + c;
                    let want = to8(y[i], 16.0, 219.0, 0.0);
                    let Some(sub) = l.chroma else {
                        assert_eq!(info.pixel_format, jpeg_decoder::PixelFormat::L8);
                        luma_err += (f64::from(pixels[i]) - want).abs();
                        continue;
                    };
                    let [red, green, blue] = [0, 1, 2].map(|k| f64::from(pixels[i * 3 + k]));
                    luma_err += (0.299 * red + 0.587 * green + 0.114 * blue - want).abs();
                    let k = (r >> sub.1) * chroma_size(sub).0 + (c >> sub.0);
                    let shown_cb = -0.168_736 * red - 0.331_264 * green + 0.5 * blue + 128.0;
                    let shown_cr = 0.5 * red - 0.418_688 * green - 0.081_312 * blue + 128.0;
                    chroma_err += (shown_cb - to8(cb[k], 128.0, 224.0, 128.0)).abs()
                        + (shown_cr - to8(cr[k], 128.0, 224.0, 128.0)).abs();
                }
            }
            let n = 70.0 * 46.0;
            assert!(
                luma_err / n < 4.0,
                "{}: mean luma error {}",
                l.name,
                luma_err / n
            );
            assert!(
                chroma_err / (2.0 * n) < 8.0,
                "{}: mean chroma error {}",
                l.name,
                chroma_err / (2.0 * n)
            );
        }
    }

    /// 把 `sample` 的 SPS 声明的编码图像尺寸改成 `width` × `height`，SPS 和码流的其余部分不变。
    fn with_picture_size(sample: &[u8], width: u32, height: u32) -> Vec<u8> {
        let ue_len = |v: u32| 2 * (u32::BITS - (v + 1).leading_zeros() - 1) as usize + 1;
        let mut stream = Vec::new();
        for unit in split_annexb(sample) {
            let unit = if nal_type(unit) == 33 {
                let mut b = Bits::new(unit);
                let old = SpsStart::read(&mut b).unwrap();
                let rbsp = b.data;
                let bit = |i: usize| (rbsp[i / 8] >> (7 - i % 8)) & 1 == 1;
                let after = b.pos;
                let before = after - ue_len(old.width) - ue_len(old.height);
                let stop = (0..rbsp.len() * 8).rev().find(|&i| bit(i)).unwrap();
                let mut bits: Vec<bool> = (0..before).map(bit).collect();
                for v in [width, height] {
                    let n = ue_len(v) / 2;
                    bits.extend(std::iter::repeat_n(false, n));
                    bits.extend((0..=n).rev().map(|k| (v + 1) >> k & 1 == 1));
                }
                bits.extend((after..stop).map(bit));
                bits.push(true);
                while !bits.len().is_multiple_of(8) {
                    bits.push(false);
                }
                // 写回 NAL 单元：负载看起来像起始码的地方插入防竞争字节
                let mut out = Vec::new();
                let mut zeros = 0;
                for byte in bits
                    .chunks(8)
                    .map(|c| c.iter().fold(0u8, |a, &b| a << 1 | u8::from(b)))
                {
                    if zeros >= 2 && byte <= 3 {
                        out.push(3);
                        zeros = 0;
                    }
                    zeros = if byte == 0 { zeros + 1 } else { 0 };
                    out.push(byte);
                }
                out
            } else {
                unit.to_vec()
            };
            stream.extend_from_slice(&[0, 0, 0, 1]);
            stream.extend_from_slice(&unit);
        }
        stream
    }

    #[test]
    fn a_coded_picture_too_large_for_any_hevc_level_is_refused_before_decoding() {
        let sps = SpsStart::read(&mut Bits::new(sps(FULL))).unwrap();
        // 尺寸不变时，改写本身不改变任何内容
        let same = with_picture_size(FULL, sps.width, sps.height);
        assert_eq!(split_annexb(&same), split_annexb(FULL));
        assert!(decode_to_jpeg(&same).is_ok());
        for (w, h) in [(65535, 65535), (8192, 8192), (1080, 40000)] {
            let big = with_picture_size(FULL, w, h);
            assert_eq!(coded_luma_samples(&big), Some(u64::from(w) * u64::from(h)));
            assert_eq!(decode_to_jpeg(&big), Err(Unsupported::TooLarge), "{w}x{h}");
        }
        // 在上限之内时码流交给解码器，解码器发现条带与尺寸不符
        let fits = with_picture_size(FULL, 4096, 4096);
        assert_ne!(decode_to_jpeg(&fits), Err(Unsupported::TooLarge));
    }

    /// WXGF 图片是用户磁盘上的文件，可能被截断或损坏：样本的每个前缀，以及随机修改、删除、重复或插入字节的样本，
    /// 都返回错误或图像，从不 panic（测试构建开启了溢出检查，所以溢出在这里也会 panic）。
    #[test]
    fn damaged_streams_give_an_error_and_never_panic() {
        use rand::{rngs::StdRng, RngExt, SeedableRng};
        for sample in [FULL, LIMITED] {
            for len in 0..=sample.len() {
                let _ = decode_to_jpeg(&sample[..len]);
            }
        }
        let mut rng = StdRng::seed_from_u64(494);
        let mut decoded = [0usize; 2];
        let mut reasons = std::collections::HashSet::new();
        for i in 0..3000 {
            let mut data = [FULL, LIMITED][i % 2].to_vec();
            for _ in 0..rng.random_range(1..=8) {
                if data.is_empty() {
                    break;
                }
                let at = rng.random_range(0..data.len());
                let end = (at + rng.random_range(1..32)).min(data.len());
                match rng.random_range(0..4) {
                    0 => data[at] ^= 1 << rng.random_range(0..8),
                    1 => data[at] = rng.random(),
                    2 => {
                        data.drain(at..end);
                    }
                    _ => {
                        let piece = data[at..end].to_vec();
                        data.splice(at..at, piece);
                    }
                }
            }
            for unit in split_annexb(&data) {
                let _ = sps_full_range(unit);
            }
            let result = decode_to_jpeg(&data);
            decoded[usize::from(result.is_ok())] += 1;
            if let Err(e) = result {
                reasons.insert(std::mem::discriminant(&e));
            }
            // 再放进 WXGF 容器，经过图片服务尝试的各个候选码流
            let mut wxgf = b"wxgf".to_vec();
            wxgf.extend_from_slice(&[0; 16]);
            wxgf.extend_from_slice(&data);
            for (_, stream) in crate::image::wxgf_hevc_candidates(&wxgf) {
                let _ = decode_to_jpeg(&stream);
            }
        }
        // 损坏的数据确实送到了解码器：有的码流仍能解码，其余的因几种不同的原因失败
        assert!(decoded.iter().all(|&n| n > 0), "{decoded:?}");
        assert!(reasons.len() >= 3, "{reasons:?}");
    }

    #[test]
    fn a_stream_without_a_picture_is_not_decoded() {
        assert!(to_jpeg(&[]).is_none());
        assert!(to_jpeg(&FULL[..FULL.len() / 3]).is_none());
        let sets_only: Vec<u8> = split_annexb(FULL)
            .into_iter()
            .filter(|u| nal_type(u) >= 32)
            .flat_map(|u| [&[0, 0, 0, 1][..], u].concat())
            .collect();
        assert!(to_jpeg(&sets_only).is_none());
    }

    /// 对码流的一处改动：在长度的某个比例处替换、删除、重复或插入一个字节。
    #[derive(Clone, Debug)]
    enum Damage {
        Replace(f64, u8),
        Remove(f64),
        Repeat(f64),
        Insert(f64, u8),
    }

    fn damage() -> impl proptest::strategy::Strategy<Value = Damage> {
        use proptest::prelude::*;
        prop_oneof![
            (0.0..1.0, any::<u8>()).prop_map(|(at, b)| Damage::Replace(at, b)),
            (0.0..1.0).prop_map(Damage::Remove),
            (0.0..1.0).prop_map(Damage::Repeat),
            (0.0..1.0, any::<u8>()).prop_map(|(at, b)| Damage::Insert(at, b)),
        ]
    }

    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "短码流的长度乘以 0..1 之间的比例"
    )]
    fn damaged(sample: &[u8], keep: f64, changes: &[Damage]) -> Vec<u8> {
        let mut data = sample[..(sample.len() as f64 * keep) as usize].to_vec();
        for change in changes {
            if data.is_empty() {
                break;
            }
            let at = |f: f64| ((data.len() as f64 * f) as usize).min(data.len() - 1);
            match *change {
                Damage::Replace(f, b) => {
                    let i = at(f);
                    data[i] = b;
                }
                Damage::Remove(f) => {
                    data.remove(at(f));
                }
                Damage::Repeat(f) => {
                    let i = at(f);
                    data.insert(i, data[i]);
                }
                Damage::Insert(f, b) => data.insert(at(f), b),
            }
        }
        data
    }

    proptest::proptest! {
        #![proptest_config(crate::property_cases(256))]

        /// 任意排列和位深的码流，截短或任意修改、删除、重复、插入字节后，单独解码和放进 WXGF 容器解码时，
        /// 都返回错误或图像，从不 panic（#502）。
        #[test]
        fn any_damaged_stream_gives_an_error_or_a_picture(
            sample in 0..SAMPLES.len(),
            keep in 0.0..=1.0f64,
            changes in proptest::collection::vec(damage(), 0..12),
        ) {
            let data = damaged(SAMPLES[sample].hevc, keep, &changes);
            let _ = decode_to_jpeg(&data);
            let mut wxgf = b"wxgf".to_vec();
            wxgf.extend_from_slice(&[0; 16]);
            wxgf.extend_from_slice(&data);
            for (_, stream) in crate::image::wxgf_hevc_candidates(&wxgf) {
                let _ = decode_to_jpeg(&stream);
            }
        }
    }
}
