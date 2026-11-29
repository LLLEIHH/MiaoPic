//! PoC 模拟数据生成（**仅用于 Step 0.4 技术验证**）。
//!
//! 真实素材的宽高比来自 `assets.natural_width / natural_height`，
//! 但 Step 0.4 阶段还没有可浏览的 1 万张图库。为了验证「60fps 滚动 +
//! 拖拽滚动条零漂移」这一**排版与渲染**命题，需要一份规模足够、
//! 且能覆盖极端宽高比的输入。
//!
//! ## 为什么是确定性伪随机而不是 `rand`
//!
//! 1. 验收要可复现：同样的 `seed` 永远得到同样的 1 万张图布局，
//!    两次运行可以逐像素比对截图
//! 2. 不引入新依赖：一个 splitmix64 足够
//!
//! ## 分布设计（刻意不只是「均匀随机」）
//!
//! | 区间 | 占比 | 覆盖的极端场景 |
//! |---|---|---|
//! | 竖图 2:3 ~ 3:4 | ~35% | 常规人像 / 手机截图 |
//! | 方图 ≈1:1 | ~10% | 文件夹图标、头像 |
//! | 横图 4:3 ~ 16:9 | ~35% | 摄影、视频截帧 |
//! | 超宽 21:9 ~ 64:9 | ~10% | 全景图、长横幅（会把一列拉得极长） |
//! | 超长竖图 1:8 ~ 1:32 | ~10% | 长网页截图、聊天记录（单卡高度可达数千 px） |
//!
//! 另外每隔 `has_aspect_every` 项注入一个 `NaN`（模拟 `natural_width` 缺失），
//! 用来验证红线 5「缺失宽高比按 1:1 锁死」。

/// 1,000 万像素级 mock 的硬上限，防止误传超大数值把内存打爆。
///
/// 1,000,000 项 × 20 Bytes = 20 MB，远低于 Node 默认堆上限。
pub const MAX_MOCK_COUNT: u32 = 1_000_000;

/// 默认 mock 规模 —— Step 0.4 的验收指标是「1 万张图」。
pub const DEFAULT_MOCK_COUNT: u32 = 10_000;

/// 每多少项注入一个「宽高比缺失」样本。
pub const MISSING_ASPECT_EVERY: u32 = 97;

/// splitmix64 状态。刻意手写而不是用 `rand`：只有 10 行，
/// 且保证跨机器 / 跨版本位级可复现（`rand` 的算法可能随版本变化）。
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

    /// 映射到 `[0, 1)` 的双精度浮点。
    fn next_f64(&mut self) -> f64 {
        // 取高 53 位保证精度，再除以 2^53
        ((self.next_u64() >> 11) as f64) / ((1u64 << 53) as f64)
    }

    /// 映射到 `[lo, hi)` 区间。
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + self.next_f64() * (hi - lo)
    }
}

/// 生成 `count` 个确定性宽高比。
///
/// 其中每 [`MISSING_ASPECT_EVERY`] 项会得到一个 `NaN`，模拟缺失尺寸的素材。
/// 调用方把它们交给 [`super::compute`] 时会被净化成 1:1。
pub fn generate_aspect_ratios(count: u32, seed: u64) -> Vec<f64> {
    let mut rng = SplitMix64::new(seed);
    let mut out = Vec::with_capacity(count as usize);

    for i in 0..count {
        // 缺失宽高比：刻意放在确定性位置，而不是随机，便于测试断言
        if MISSING_ASPECT_EVERY != 0 && i % MISSING_ASPECT_EVERY == MISSING_ASPECT_EVERY - 1 {
            out.push(f64::NAN);
            continue;
        }

        // 分桶：用同一次取数的低位决定桶，避免不同桶之间分布互相影响
        let bucket = (rng.next_u64() % 100) as u32;
        let aspect = match bucket {
            // 竖图 2:3 ~ 3:4
            0..=34 => rng.range(2.0 / 3.0, 3.0 / 4.0),
            // 方图 ≈1:1（带一点抖动，避免所有方图完全等高而看不出错位）
            35..=44 => rng.range(0.92, 1.08),
            // 横图 4:3 ~ 16:9
            45..=79 => rng.range(4.0 / 3.0, 16.0 / 9.0),
            // 超宽全景 21:9 ~ 64:9（把某一列拉得极长）
            80..=89 => rng.range(21.0 / 9.0, 64.0 / 9.0),
            // 超长竖图 1:8 ~ 1:32（单卡高度可达数千 px）
            _ => rng.range(1.0 / 32.0, 1.0 / 8.0),
        };
        out.push(aspect);
    }

    out
}

#[cfg(test)]
#[path = "mock_tests.rs"]
mod tests;
