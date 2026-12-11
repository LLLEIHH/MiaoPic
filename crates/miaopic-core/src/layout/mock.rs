//! 确定性 PoC 模拟宽高比生成（splitmix64，跨版本位级可复现）。

/// 100 万项硬上限（20 MB），防止误传超大值。
pub const MAX_MOCK_COUNT: u32 = 1_000_000;
/// 默认 mock 规模（1 万张图）。
pub const DEFAULT_MOCK_COUNT: u32 = 10_000;
/// 每多少项注入一个 `NaN`（模拟缺失尺寸）。
pub const MISSING_ASPECT_EVERY: u32 = 97;

struct SplitMix64(u64);

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.next_f64() * (hi - lo)
    }
}

/// 生成 `count` 个确定性宽高比；每 [`MISSING_ASPECT_EVERY`] 项注入 `NaN`。
pub fn generate_aspect_ratios(count: u32, seed: u64) -> Vec<f64> {
    let mut rng = SplitMix64::new(seed);
    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count {
        if MISSING_ASPECT_EVERY != 0 && i % MISSING_ASPECT_EVERY == MISSING_ASPECT_EVERY - 1 {
            out.push(f64::NAN);
            continue;
        }
        let aspect = match (rng.next_u64() % 100) as u32 {
            0..=34 => rng.range(2.0 / 3.0, 3.0 / 4.0),
            35..=44 => rng.range(0.92, 1.08),
            45..=79 => rng.range(4.0 / 3.0, 16.0 / 9.0),
            80..=89 => rng.range(21.0 / 9.0, 64.0 / 9.0),
            _ => rng.range(1.0 / 32.0, 1.0 / 8.0),
        };
        out.push(aspect);
    }
    out
}

#[cfg(test)]
#[path = "mock_tests.rs"]
mod tests;
