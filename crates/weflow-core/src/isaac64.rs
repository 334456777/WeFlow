//! 解密微信朋友圈图片和视频用的 ISAAC-64 密钥流。
//!
//! 密钥流就是标准的 ISAAC-64 生成器的输出，与厂商的 WASM（`WxIsaac64`）给出的相同：用十进制的密钥作为
//! `randrsl[0]` 初始化，每一批从 `randrsl[255]` 输出到 `randrsl[0]`，每个 64 位字按大端序列化。
//!
//! 桌面版的纯 TypeScript 回退实现通过有损的 `Number()` 转换索引 `mm`，生成的不是这个密钥流；
//! 测试中的向量取自真实的 WASM 模块的输出。

const SIZE: usize = 256;

/// ISAAC-64 生成器的状态。
struct Isaac64 {
    mm: [u64; SIZE],
    rs: [u64; SIZE],
    aa: u64,
    bb: u64,
    cc: u64,
    count: usize,
}

impl Isaac64 {
    /// 以 `seed` 作为 `randrsl[0]` 初始化的生成器。
    pub fn new(seed: u64) -> Self {
        let mut s = Isaac64 {
            mm: [0; SIZE],
            rs: [0; SIZE],
            aa: 0,
            bb: 0,
            cc: 0,
            count: 0,
        };
        s.rs[0] = seed;
        // 黄金分割数经过四轮混合后的值（参考实现中预先算好）
        let mut v: [u64; 8] = [
            0x647c4677a2884b7c,
            0xb9f8b322c73ac862,
            0x8c0ea5053d4712a0,
            0xb29b2e824a595524,
            0x82f053db8355e0ce,
            0x48fe4a0fa5a09315,
            0xae985bf2cbfc89ed,
            0x98f5704f6c44c0ab,
        ];
        for pass in 0..2 {
            for i in (0..SIZE).step_by(8) {
                for (j, vj) in v.iter_mut().enumerate() {
                    let add = if pass == 0 { s.rs[i + j] } else { s.mm[i + j] };
                    *vj = vj.wrapping_add(add);
                }
                mix(&mut v);
                s.mm[i..i + 8].copy_from_slice(&v);
            }
        }
        s.refill();
        s
    }

    /// 解析十进制的密钥：与 `strtoull(key, NULL, 10)` 一样只取开头的数字；开头不是数字时为 0。
    /// 数字超出 `u64` 时为 0，而 `strtoull` 得 `u64::MAX`：微信的密钥是 64 位整数，写不出更大的数。
    fn from_key(key: &str) -> Self {
        let digits: String = key
            .trim()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        Self::new(digits.parse::<u64>().unwrap_or(0))
    }

    /// 生成下一批 256 个数，放进 `rs`。
    fn refill(&mut self) {
        self.cc = self.cc.wrapping_add(1);
        self.bb = self.bb.wrapping_add(self.cc);
        for i in 0..SIZE {
            let x = self.mm[i];
            self.aa = match i & 3 {
                0 => self.aa ^ !(self.aa << 21),
                1 => self.aa ^ (self.aa >> 5),
                2 => self.aa ^ (self.aa << 12),
                _ => self.aa ^ (self.aa >> 33),
            };
            self.aa = self.mm[(i + SIZE / 2) & (SIZE - 1)].wrapping_add(self.aa);
            let y = self.mm[((x >> 3) & 255) as usize]
                .wrapping_add(self.aa)
                .wrapping_add(self.bb);
            self.mm[i] = y;
            self.bb = self.mm[((y >> 11) & 255) as usize].wrapping_add(x);
            self.rs[i] = self.bb;
        }
        self.count = SIZE;
    }

    /// 密钥流的下一个 64 位字：每一批从 `rs[255]` 往下取到 `rs[0]`。
    pub fn next_u64(&mut self) -> u64 {
        if self.count == 0 {
            self.refill();
        }
        self.count -= 1;
        self.rs[self.count]
    }

    /// `size` 字节的密钥流（各个字按大端写出，截到 `size`）。
    fn keystream(&mut self, size: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(size + 8);
        while out.len() < size {
            out.extend_from_slice(&self.next_u64().to_be_bytes());
        }
        out.truncate(size);
        out
    }
}

/// ISAAC-64 初始化时对八个数做的一轮混合。
fn mix(v: &mut [u64; 8]) {
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *v;
    a = a.wrapping_sub(e);
    f ^= h >> 9;
    h = h.wrapping_add(a);
    b = b.wrapping_sub(f);
    g ^= a << 9;
    a = a.wrapping_add(b);
    c = c.wrapping_sub(g);
    h ^= b >> 23;
    b = b.wrapping_add(c);
    d = d.wrapping_sub(h);
    a ^= c << 15;
    c = c.wrapping_add(d);
    e = e.wrapping_sub(a);
    b ^= d >> 14;
    d = d.wrapping_add(e);
    f = f.wrapping_sub(b);
    c ^= e << 20;
    e = e.wrapping_add(f);
    g = g.wrapping_sub(c);
    d ^= f >> 17;
    f = f.wrapping_add(g);
    h = h.wrapping_sub(d);
    e ^= g << 14;
    g = g.wrapping_add(h);
    *v = [a, b, c, d, e, f, g, h];
}

/// 把 `data` 与 `key` 的密钥流异或；给了 `limit` 时只处理前 `limit` 个字节（视频只加密了开头的 128 KiB）。
pub fn xor_in_place(data: &mut [u8], key: &str, limit: Option<usize>) {
    let n = limit.map_or(data.len(), |l| l.min(data.len()));
    let ks = Isaac64::from_key(key).keystream(n);
    for (b, k) in data[..n].iter_mut().zip(ks) {
        *b ^= k;
    }
}

#[cfg(test)]
#[expect(
    clippy::cast_possible_truncation,
    reason = "测试的值都在范围内，或者本来就要回绕"
)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    // 测试向量取自桌面版附带的厂商 WASM 模块（wasm_video_decode.wasm，WxIsaac64）的输出。
    #[test]
    fn matches_vendor_wasm_first_batch() {
        let ks = Isaac64::from_key("2105122989").keystream(32);
        assert_eq!(
            hex(&ks),
            "89cd4cd8f38b2190b5756244f6d7c75f9ea92584164b69b400b924e93acf563c"
        );
        assert_eq!(
            hex(&Isaac64::from_key("1").keystream(13)),
            "e19ed5d2ca98af2da7a18d07ca"
        );
    }

    #[test]
    fn matches_vendor_wasm_across_batches() {
        let ks = Isaac64::from_key("2105122989").keystream(4200);
        assert_eq!(
            hex(&ks[2040..2072]),
            "a1f2d5e4f943482900b4cc589cce41bc045143d889fad6b1172e530846d8a4e3"
        );
        assert_eq!(
            hex(&ks[4168..4200]),
            "20870d6e9921d2121cd4d13ed157ed55bf8b35498cb696fdcb19d6227f3a120c"
        );
    }

    /// 密钥只取开头的数字（前面的空白跳过）；开头不是数字或超出 `u64` 时与密钥 0 相同。
    #[test]
    fn a_key_is_read_from_its_leading_digits() {
        let stream = |key: &str| Isaac64::from_key(key).keystream(24);
        assert_eq!(stream(" 2105122989abc"), stream("2105122989"));
        assert_eq!(
            stream("18446744073709551615"),
            Isaac64::new(u64::MAX).keystream(24)
        );
        for zero in [
            "",
            "abc",
            "-5",
            "18446744073709551616",
            "99999999999999999999999",
        ] {
            assert_eq!(stream(zero), Isaac64::new(0).keystream(24), "{zero:?}");
        }
        assert_ne!(stream("1"), stream("0"));
    }

    #[test]
    fn xor_is_involutive_and_respects_limit() {
        let original: Vec<u8> = (0..300u32).map(|i| i as u8).collect();
        let mut data = original.clone();
        xor_in_place(&mut data, "42", Some(100));
        assert_ne!(data[..100], original[..100]);
        assert_eq!(data[100..], original[100..]);
        xor_in_place(&mut data, "42", Some(100));
        assert_eq!(data, original);
    }
}
