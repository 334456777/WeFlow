//! 模糊测试语音消息的 SILK v3 解码（`weflow-silk`，调用内置的 Skype SILK SDK）。
//!
//! 输入的第一个字节选择输出的采样率（`weflow_fuzz::SAMPLE_RATES`），其余是语音数据。
//! 解码出的 PCM 是 16 位的采样，字节数必须是偶数。
#![no_main]

use libfuzzer_sys::fuzz_target;
use weflow_fuzz::SAMPLE_RATES;

fuzz_target!(|data: &[u8]| {
    let Some((&rate, silk)) = data.split_first() else {
        return;
    };
    let rate = SAMPLE_RATES[usize::from(rate) % SAMPLE_RATES.len()];
    if let Ok(pcm) = weflow_silk::decode(silk, rate) {
        assert!(pcm.len() % 2 == 0, "{} bytes of 16-bit PCM", pcm.len());
    }
});
