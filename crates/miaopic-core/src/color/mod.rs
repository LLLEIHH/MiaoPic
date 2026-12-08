//! 色彩空间换算、色名解析与内存 CIELAB 检索索引（Step 1.4 + Phase 5）。
//!
//! - sRGB → CIELAB(D65) 换算（`asset_colors` 存的就是 Lab）
//! - 十六进制 / 中英文预设色名 → RGB / Lab
//! - [`index`]：按库缓存的紧凑内存 Lab 向量表（支持主次色与 ΔE 排序）

pub mod index;

pub use index::{ColorHit, ColorIndex, ColorSearchScope};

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
/// 不处理 `#RRGGBBAA` —— 素材色卡只存不透明颜色，多出的 alpha 段返回 `None`。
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

/// 中文色族中心表。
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

/// 英文常用色名表（与中文色族中心严格对齐，大小写不敏感）。
const ENGLISH_PRESETS: &[(&str, (u8, u8, u8))] = &[
    ("red", (220, 38, 38)),
    ("crimson", (220, 38, 38)),
    ("orange", (249, 115, 22)),
    ("amber", (245, 158, 11)),
    ("gold", (212, 175, 55)),
    ("golden", (212, 175, 55)),
    ("yellow", (250, 204, 21)),
    ("warmyellow", (248, 210, 90)),
    ("warm_yellow", (248, 210, 90)),
    ("warm-yellow", (248, 210, 90)),
    ("lemon", (253, 224, 71)),
    ("beige", (245, 235, 205)),
    ("cream", (245, 235, 205)),
    ("khaki", (196, 178, 143)),
    ("brown", (120, 72, 42)),
    ("coffee", (92, 64, 51)),
    ("green", (34, 160, 72)),
    ("lime", (124, 179, 66)),
    ("darkgreen", (22, 78, 62)),
    ("dark_green", (22, 78, 62)),
    ("dark-green", (22, 78, 62)),
    ("forest", (22, 78, 62)),
    ("cyan", (20, 184, 166)),
    ("teal", (20, 184, 166)),
    ("blue", (35, 80, 210)),
    ("skyblue", (56, 189, 248)),
    ("sky_blue", (56, 189, 248)),
    ("sky-blue", (56, 189, 248)),
    ("azure", (56, 189, 248)),
    ("navy", (30, 58, 110)),
    ("purple", (139, 92, 246)),
    ("violet", (139, 92, 246)),
    ("pink", (244, 114, 182)),
    ("magenta", (225, 29, 72)),
    ("rose", (225, 29, 72)),
    ("burgundy", (128, 24, 48)),
    ("maroon", (128, 24, 48)),
    ("wine", (128, 24, 48)),
    ("white", (246, 246, 246)),
    ("gray", (128, 128, 128)),
    ("grey", (128, 128, 128)),
    ("lightgray", (200, 200, 200)),
    ("lightgrey", (200, 200, 200)),
    ("light_gray", (200, 200, 200)),
    ("light-gray", (200, 200, 200)),
    ("silver", (200, 200, 200)),
    ("darkgray", (64, 64, 64)),
    ("darkgrey", (64, 64, 64)),
    ("dark_gray", (64, 64, 64)),
    ("dark-gray", (64, 64, 64)),
    ("charcoal", (64, 64, 64)),
    ("black", (18, 18, 18)),
];

/// 解析颜色值（`#FF5500`、`FF5500`、中文色名或英文色名）为 sRGB 三元组。
pub fn parse_color_rgb(value: &str) -> Option<(u8, u8, u8)> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }

    if let Some(rgb) = parse_hex(v) {
        return Some(rgb);
    }

    for (name, rgb) in PRESETS {
        if *name == v {
            return Some(*rgb);
        }
    }

    let lower = v.to_ascii_lowercase();
    for (name, rgb) in ENGLISH_PRESETS {
        if *name == lower {
            return Some(*rgb);
        }
    }
    None
}

/// 解析一个颜色值：`#FF5500`、`FF5500`、`暖黄`、`red`、`navy`。
///
/// 预设色名同时接受中文与英文（大小写不敏感）。
pub fn parse_color(value: &str) -> Option<Lab> {
    parse_color_rgb(value).map(|(r, g, b)| rgb_to_lab(r, g, b))
}

/// 全部中文预设色名（自动补全 / 语法提示用）。
pub fn preset_names() -> Vec<&'static str> {
    PRESETS.iter().map(|(n, _)| *n).collect()
}

/// 全部英文预设色名。
pub fn english_preset_names() -> Vec<&'static str> {
    ENGLISH_PRESETS.iter().map(|(n, _)| *n).collect()
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
