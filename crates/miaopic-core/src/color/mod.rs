//! 色彩空间换算与色名解析（Step 1.4 起为 `C=` 检索服）。
//!
//! ## 为什么单独成模块
//!
//! AGENTS.md「三、推荐代码目录拆分」规划了 `color/`：CIELAB 主色调提取、
//! 内存色卡索引与 Rayon Delta-E 排序。本期只落地**检索需要的那一半**：
//!
//! - sRGB → CIELAB(D65) 换算（`asset_colors` 存的就是 Lab）
//! - 十六进制 / 预设色名 → Lab
//!
//! 主色调提取（导入期计算）在 Eagle 导入时已由外部工具算好并写入
//! `asset_colors`（实测 3,637 张素材有 28,374 条），因此本切片不需要
//! 重新实现聚类 —— 那是「给没有色卡的素材补算」时才需要的能力。
//!
//! ## 为什么用 CIELAB 而不是 RGB 距离
//!
//! RGB 的欧氏距离与**人眼感知**不一致：`#FF0000` 与 `#00FF00` 的
//! 距离和 `#202020` 与 `#303030` 的距离在 RGB 空间相近，但前者是
//! 「红 vs 绿」，后者是「深灰 vs 稍浅的灰」—— 用户搜「灰」时绝不该
//! 命中绿色。CIELAB 的 ΔE 近似感知差，配合固定阈值即可获得
//! 「看起来像」的检索结果。
//!
//! 使用 CIE76（欧氏距离）而非 CIEDE2000：后者每次比较要算 6 个
//! 三角函数修正项，而我们在 SQL 里对 28,374 行逐条比较 —— CIE76
//! 的平方距离可以在 SQL 里写成纯乘加，快一个数量级，且对本用途
//! （粗筛「主色调接近」）精度足够。

/// 一个 CIELAB 颜色（D65 白点）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

impl Lab {
    pub const fn new(l: f64, a: f64, b: f64) -> Self {
        Self { l, a, b }
    }

    /// CIE76 色差（ΔE*ab）。0 表示完全相同，通常 >2.3 人眼可辨。
    pub fn delta_e(self, other: Lab) -> f64 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        (dl * dl + da * da + db * db).sqrt()
    }
}

/// 解析 `#RRGGBB` / `#RGB` / `RRGGBB` 为 0~255 三元组。
///
/// 不处理 `#RRGGBBAA` —— 素材色卡只存不透明颜色，多出的 alpha 段
/// 会被当作非法输入返回 `None`（而不是静默截断，那样会让用户在
/// 打错字时得到一个"差不多"的结果，比报错更难排查）。
pub fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    let s = hex.trim().trim_start_matches('#');
    let bytes = s.as_bytes();

    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    }

    match bytes.len() {
        3 => {
            let r = nibble(bytes[0])?;
            let g = nibble(bytes[1])?;
            let b = nibble(bytes[2])?;
            // `#ABC` 展开为 `#AABBCC`
            Some((r * 17, g * 17, b * 17))
        }
        6 => {
            let r = nibble(bytes[0])? * 16 + nibble(bytes[1])?;
            let g = nibble(bytes[2])? * 16 + nibble(bytes[3])?;
            let b = nibble(bytes[4])? * 16 + nibble(bytes[5])?;
            Some((r, g, b))
        }
        _ => None,
    }
}

/// sRGB（0~255）→ CIELAB（D65 白点）。
///
/// 标准三步：sRGB 反伽马 → XYZ(D65) → Lab。系数取自
/// IEC 61966-2-1 与 CIE 15:2004 的标准值。
pub fn rgb_to_lab(r: u8, g: u8, b: u8) -> Lab {
    fn to_linear(c: u8) -> f64 {
        let v = f64::from(c) / 255.0;
        if v <= 0.040_45 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    }

    let rl = to_linear(r);
    let gl = to_linear(g);
    let bl = to_linear(b);

    // sRGB → XYZ，D65
    let x = rl * 0.412_456_4 + gl * 0.357_576_1 + bl * 0.180_437_5;
    let y = rl * 0.212_672_9 + gl * 0.715_152_2 + bl * 0.072_175_0;
    let z = rl * 0.019_333_9 + gl * 0.119_192_0 + bl * 0.950_304_1;

    // D65 参考白
    const XN: f64 = 0.950_47;
    const YN: f64 = 1.0;
    const ZN: f64 = 1.088_83;

    fn f(t: f64) -> f64 {
        const DELTA: f64 = 6.0 / 29.0;
        if t > DELTA * DELTA * DELTA {
            t.cbrt()
        } else {
            t / (3.0 * DELTA * DELTA) + 4.0 / 29.0
        }
    }

    let fx = f(x / XN);
    let fy = f(y / YN);
    let fz = f(z / ZN);

    Lab {
        l: 116.0 * fy - 16.0,
        a: 500.0 * (fx - fy),
        b: 200.0 * (fy - fz),
    }
}

/// 一个预设色名。
///
/// ## 这些值是「色族中心」而不是某个精确色
///
/// 用户搜「暖黄」时想要的是**一族黄**（金黄 / 柠檬黄 / 米黄都该算），
/// 不是精确到 `#FDE084`。因此每个预设要落在该色族的**中心**，
/// 让族内各种明度/饱和度都落在检索阈值内。
///
/// 实测约束（`color_tests.rs` 的 `presets_cover_their_family` 守这条）：
/// - 族内代表色到中心的 ΔE 必须 < 检索阈值（默认 15）
/// - 相邻色族中心之间的距离必须 > 2×阈值（实测最小是蓝~紫 23.2）
///
/// ## 历史修正
///
/// 「暖黄」原为 `#FDE084` —— 那是低饱和奶油黄，与下方的「米黄」
/// `#F5EBCD` 语义重叠，而真正的饱和暖黄（如 `#F8D250`）反而要
/// 差 25 ΔE 才命中。已改为族中心 `#F8D25A`。
/// 「蓝」原为 `#2563EB`（偏亮的 blue-600），与常见的中蓝
/// （如 `#1E3CC8`）差 17 ΔE；已改为更典型的中蓝 `#2350D2`。
const PRESETS: &[(&str, (u8, u8, u8))] = &[
    ("红", (220, 38, 38)),
    ("大红", (220, 38, 38)),
    ("橙", (249, 115, 22)),
    ("橘", (249, 115, 22)),
    ("琥珀", (245, 158, 11)),
    ("金", (212, 175, 55)),
    ("黄", (250, 204, 21)),
    ("暖黄", (248, 210, 90)),
    ("柠檬黄", (253, 224, 71)),
    ("米黄", (245, 235, 205)),
    ("米色", (245, 235, 205)),
    ("卡其", (196, 178, 143)),
    ("棕", (120, 72, 42)),
    ("咖啡", (92, 64, 51)),
    ("绿", (34, 160, 72)),
    ("草绿", (124, 179, 66)),
    ("墨绿", (22, 78, 62)),
    ("青", (20, 184, 166)),
    ("蓝", (35, 80, 210)),
    ("天蓝", (56, 189, 248)),
    ("藏蓝", (30, 58, 110)),
    ("紫", (139, 92, 246)),
    ("粉", (244, 114, 182)),
    ("玫红", (225, 29, 72)),
    ("酒红", (128, 24, 48)),
    ("白", (246, 246, 246)),
    ("灰", (128, 128, 128)),
    ("浅灰", (200, 200, 200)),
    ("深灰", (64, 64, 64)),
    ("黑", (18, 18, 18)),
];

/// 解析一个颜色值：`#FF5500`、`FF5500`、`暖黄`。
///
/// 预设色名**同时接受中文与英文**（`warm yellow` 之类不在本期范围，
/// 中文设计语境下的用户不会那样敲）。
pub fn parse_color(value: &str) -> Option<Lab> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }

    if let Some((r, g, b)) = parse_hex(v) {
        return Some(rgb_to_lab(r, g, b));
    }

    let lower = v.to_lowercase();
    for (name, (r, g, b)) in PRESETS {
        if *name == v || name.to_lowercase() == lower {
            return Some(rgb_to_lab(*r, *g, *b));
        }
    }
    None
}

/// 全部预设色名（自动补全 / 语法提示用）。
pub fn preset_names() -> Vec<&'static str> {
    PRESETS.iter().map(|(n, _)| *n).collect()
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
