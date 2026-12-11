//! 色彩空间换算、色名解析与内存 CIELAB 检索索引（Step 1.4 + Phase 5）。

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
        let (dl, da, db) = (self.l - other.l, self.a - other.a, self.b - other.b);
        (dl * dl + da * da + db * db).sqrt()
    }
}

/// 解析 `#RRGGBB` / `#RGB` / `RRGGBB` 为 0~255 三元组（不接受 `#RRGGBBAA`）。
pub fn parse_hex(hex: &str) -> Option<(u8, u8, u8)> {
    let b = hex.trim().trim_start_matches('#').as_bytes();
    let nib = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    match b.len() {
        3 => Some((nib(b[0])? * 17, nib(b[1])? * 17, nib(b[2])? * 17)),
        6 => Some((
            nib(b[0])? * 16 + nib(b[1])?,
            nib(b[2])? * 16 + nib(b[3])?,
            nib(b[4])? * 16 + nib(b[5])?,
        )),
        _ => None,
    }
}

/// sRGB（0~255）→ CIELAB（D65 白点，IEC 61966-2-1 / CIE 15:2004）。
pub fn rgb_to_lab(r: u8, g: u8, b: u8) -> Lab {
    let to_lin = |c: u8| {
        let v = f64::from(c) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let (rl, gl, bl) = (to_lin(r), to_lin(g), to_lin(b));

    let x = rl * 0.412_456_4 + gl * 0.357_576_1 + bl * 0.180_437_5;
    let y = rl * 0.212_672_9 + gl * 0.715_152_2 + bl * 0.072_175_0;
    let z = rl * 0.019_333_9 + gl * 0.119_192_0 + bl * 0.950_304_1;

    let f = |t: f64| {
        const D: f64 = 6.0 / 29.0;
        if t > D * D * D { t.cbrt() } else { t / (3.0 * D * D) + 4.0 / 29.0 }
    };
    let (fx, fy, fz) = (f(x / 0.950_47), f(y), f(z / 1.088_83));
    Lab {
        l: 116.0 * fy - 16.0,
        a: 500.0 * (fx - fy),
        b: 200.0 * (fy - fz),
    }
}

/// 预设色族中心表（按同 RGB 分组，中英文严格对齐同一中心值）。
type PresetGroup = (&'static [&'static str], &'static [&'static str], (u8, u8, u8));

const PRESET_GROUPS: &[PresetGroup] = &[
    (&["红", "大红"], &["red", "crimson"], (220, 38, 38)),
    (&["橙", "橘"], &["orange"], (249, 115, 22)),
    (&["琥珀"], &["amber"], (245, 158, 11)),
    (&["金"], &["gold", "golden"], (212, 175, 55)),
    (&["黄"], &["yellow"], (250, 204, 21)),
    (&["暖黄"], &["warmyellow", "warm_yellow", "warm-yellow"], (248, 210, 90)),
    (&["柠檬黄"], &["lemon"], (253, 224, 71)),
    (&["米黄", "米色"], &["beige", "cream"], (245, 235, 205)),
    (&["卡其"], &["khaki"], (196, 178, 143)),
    (&["棕"], &["brown"], (120, 72, 42)),
    (&["咖啡"], &["coffee"], (92, 64, 51)),
    (&["绿"], &["green"], (34, 160, 72)),
    (&["草绿"], &["lime"], (124, 179, 66)),
    (&["墨绿"], &["darkgreen", "dark_green", "dark-green", "forest"], (22, 78, 62)),
    (&["青"], &["cyan", "teal"], (20, 184, 166)),
    (&["蓝"], &["blue"], (35, 80, 210)),
    (&["天蓝"], &["skyblue", "sky_blue", "sky-blue", "azure"], (56, 189, 248)),
    (&["藏蓝"], &["navy"], (30, 58, 110)),
    (&["紫"], &["purple", "violet"], (139, 92, 246)),
    (&["粉"], &["pink"], (244, 114, 182)),
    (&["玫红"], &["magenta", "rose"], (225, 29, 72)),
    (&["酒红"], &["burgundy", "maroon", "wine"], (128, 24, 48)),
    (&["白"], &["white"], (246, 246, 246)),
    (&["灰"], &["gray", "grey"], (128, 128, 128)),
    (&["浅灰"], &["lightgray", "lightgrey", "light_gray", "light-gray", "silver"], (200, 200, 200)),
    (&["深灰"], &["darkgray", "darkgrey", "dark_gray", "dark-gray", "charcoal"], (64, 64, 64)),
    (&["黑"], &["black"], (18, 18, 18)),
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
    if let Some((_, _, rgb)) = PRESET_GROUPS.iter().find(|(zh, _, _)| zh.contains(&v)) {
        return Some(*rgb);
    }
    let lower = v.to_ascii_lowercase();
    PRESET_GROUPS
        .iter()
        .find(|(_, en, _)| en.contains(&lower.as_str()))
        .map(|(_, _, rgb)| *rgb)
}

/// 解析一个颜色值：`#FF5500`、`FF5500`、`暖黄`、`red`、`navy`。
pub fn parse_color(value: &str) -> Option<Lab> {
    parse_color_rgb(value).map(|(r, g, b)| rgb_to_lab(r, g, b))
}

/// 全部中文预设色名（自动补全 / 语法提示用）。
pub fn preset_names() -> Vec<&'static str> {
    PRESET_GROUPS.iter().flat_map(|(zh, _, _)| zh.iter().copied()).collect()
}

/// 全部英文预设色名。
pub fn english_preset_names() -> Vec<&'static str> {
    PRESET_GROUPS.iter().flat_map(|(_, en, _)| en.iter().copied()).collect()
}

#[cfg(test)]
#[path = "color_tests.rs"]
mod tests;
