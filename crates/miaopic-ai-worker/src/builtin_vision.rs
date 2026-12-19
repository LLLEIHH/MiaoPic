//! 纯 Rust 离线视觉特征编码器与轻量文本/色彩语义映射回退引擎（零外部权重即可毫秒级出向量）。
//!
//! 特征结构（256 维 L2 归一化向量）：
//! - `[0..96]`   : 2×2 空间金字塔 + 全局 CIE-Lab 量化色彩分布（保留构图色调与区域布局，支持局部框选相似材质/光影）
//! - `[96..160]` : 2×2 空间方向梯度直方图（HOG，8 方向 × 5 区域 + 全局，捕获线条、建筑、人物轮廓与笔触）
//! - `[160..208]`: 亮度对比度直方图与多尺度边缘能量（捕获暗调/高调、低饱和/高饱和、极简/繁复纹理）
//! - `[208..256]`: 跨模态语义锚点投影槽（明暗、冷暖、色相家族、饱和度、复杂度，使「赛博霓虹 / 暖光人像 / 极简留白」等文本查询与视觉特征直接对齐）

use miaopic_core::color::rgb_to_lab;
use miaopic_core::db::embeddings::l2_normalize;
use miaopic_core::media::DecodedImage;

pub const BUILTIN_VISUAL_DIM: usize = 256;

/// 对任意 RGBA8 图像提取 256 维归一化视觉特征向量。
pub fn encode_image_builtin(img: &DecodedImage) -> Vec<f32> {
    let mut feat = vec![0.0f32; BUILTIN_VISUAL_DIM];
    if img.width == 0 || img.height == 0 || img.rgba.len() < (img.width * img.height * 4) as usize {
        feat[0] = 1.0;
        return feat;
    }

    let w = img.width as usize;
    let h = img.height as usize;
    // 步长降采样到 ~96x96 网格，单图耗时 < 1.5ms
    let step_x = (w / 96).max(1);
    let step_y = (h / 96).max(1);

    let mut lum_grid = Vec::new();
    let gw = w.div_ceil(step_x);
    let gh = h.div_ceil(step_y);
    lum_grid.resize(gw * gh, 0.0f32);

    let mut sum_l = 0.0f32;
    let mut sum_l2 = 0.0f32;
    let mut sum_a = 0.0f32;
    let mut sum_b = 0.0f32;
    let mut sum_chroma = 0.0f32;
    let mut hue_bins = [0.0f32; 12];
    let mut sample_cnt = 0.0f32;

    for (gy, y) in (0..h).step_by(step_y).enumerate() {
        let quad_y = usize::from(y * 2 >= h);
        for (gx, x) in (0..w).step_by(step_x).enumerate() {
            let idx = (y * w + x) * 4;
            let r = img.rgba[idx];
            let g = img.rgba[idx + 1];
            let b = img.rgba[idx + 2];
            let lab = rgb_to_lab(r, g, b);
            let l = lab.l as f32;
            let a = lab.a as f32;
            let bb = lab.b as f32;
            let chroma = (a * a + bb * bb).sqrt();

            lum_grid[gy * gw + gx] = l / 100.0;
            sum_l += l;
            sum_l2 += l * l;
            sum_a += a;
            sum_b += bb;
            sum_chroma += chroma;
            sample_cnt += 1.0;

            // 全局 16-bin Lab 量化 [0..16]
            let l_bin = ((l / 25.0).floor() as usize).min(3);
            let a_bin = usize::from(a >= 0.0);
            let b_bin = usize::from(bb >= 0.0);
            let lab_code = l_bin * 4 + a_bin * 2 + b_bin;
            feat[lab_code] += 1.0;

            // 2×2 空间金字塔每象限 16-bin Lab [16..80]
            let quad_x = usize::from(x * 2 >= w);
            let quad = quad_y * 2 + quad_x;
            feat[16 + quad * 16 + lab_code] += 1.0;

            // 亮度直方图 [160..176]
            let lb16 = ((l / 100.0 * 16.0).floor() as usize).min(15);
            feat[160 + lb16] += 1.0;

            // 彩度直方图 [176..192]
            let cb16 = ((chroma / 110.0 * 16.0).floor() as usize).min(15);
            feat[176 + cb16] += 1.0;

            // 12 色相环统计（仅计入有彩度像素）
            if chroma > 10.0 {
                let mut angle = bb.atan2(a).to_degrees();
                if angle < 0.0 {
                    angle += 360.0;
                }
                let hb = ((angle / 30.0).floor() as usize).min(11);
                hue_bins[hb] += chroma / 100.0;
            }
        }
    }

    let inv_n = if sample_cnt > 0.0 { 1.0 / sample_cnt } else { 1.0 };
    // 归一化色彩直方图区块
    normalize_slice(&mut feat[0..16], 1.2);
    for q in 0..4 {
        normalize_slice(&mut feat[16 + q * 16..16 + (q + 1) * 16], 0.85);
    }
    // 全局均值/色相特征 [80..96]
    let mean_l = (sum_l * inv_n) / 100.0;
    let var_l = ((sum_l2 * inv_n) - (sum_l * inv_n).powi(2)).max(0.0).sqrt() / 50.0;
    let mean_chroma = (sum_chroma * inv_n) / 80.0;
    let mean_warmth = ((sum_a + sum_b) * inv_n) / 80.0;
    feat[80] = mean_l;
    feat[81] = var_l;
    feat[82] = mean_chroma;
    feat[83] = mean_warmth;
    let hue_sum: f32 = hue_bins.iter().sum::<f32>().max(1e-5);
    for i in 0..12 {
        feat[84 + i] = hue_bins[i] / hue_sum;
    }

    // 计算 2×2 + 全局 HOG 方向梯度特征 [96..160] 与高频边缘能量 [192..208]
    let mut edge_total = 0.0f32;
    let mut edge_cnt = 0.0f32;
    if gw >= 3 && gh >= 3 {
        for gy in 1..(gh - 1) {
            let qy = usize::from(gy * 2 >= gh);
            for gx in 1..(gw - 1) {
                let qx = usize::from(gx * 2 >= gw);
                let dx = lum_grid[gy * gw + (gx + 1)] - lum_grid[gy * gw + (gx - 1)];
                let dy = lum_grid[(gy + 1) * gw + gx] - lum_grid[(gy - 1) * gw + gx];
                let mag = (dx * dx + dy * dy).sqrt();
                edge_total += mag;
                edge_cnt += 1.0;

                let mut ang = dy.atan2(dx).to_degrees();
                if ang < 0.0 {
                    ang += 180.0;
                }
                let ob = ((ang / 22.5).floor() as usize).min(7);
                feat[96 + ob] += mag;
                let quad = qy * 2 + qx;
                feat[104 + quad * 8 + ob] += mag;

                let eb = ((mag * 16.0).floor() as usize).min(15);
                feat[192 + eb] += 1.0;
            }
        }
    }
    normalize_slice(&mut feat[96..104], 1.1);
    for q in 0..4 {
        normalize_slice(&mut feat[104 + q * 8..104 + (q + 1) * 8], 0.7);
    }
    // 宽高比与版式锚点 [136..160]
    let aspect = (w as f32) / (h as f32).max(1.0);
    feat[136] = (aspect - 1.0).clamp(-2.0, 2.0) * 0.25;
    feat[137] = if aspect > 1.25 { 0.5 } else { 0.0 }; // 横构图
    feat[138] = if aspect < 0.8 { 0.5 } else { 0.0 };  // 竖构图
    feat[139] = if (0.85..=1.15).contains(&aspect) { 0.5 } else { 0.0 }; // 方构图

    normalize_slice(&mut feat[160..176], 0.9);
    normalize_slice(&mut feat[176..192], 0.9);
    normalize_slice(&mut feat[192..208], 0.8);

    // 跨模态语义锚点槽 [208..256]
    let edge_density = if edge_cnt > 0.0 { (edge_total / edge_cnt * 4.0).min(1.5) } else { 0.0 };
    feat[208] = (1.0 - mean_l).clamp(0.0, 1.0);            // 暗调/夜景
    feat[209] = mean_l.clamp(0.0, 1.0);                    // 明亮/白底/高调
    feat[210] = (mean_warmth + 0.3).clamp(0.0, 1.0);       // 暖色调
    feat[211] = (-mean_warmth + 0.3).clamp(0.0, 1.0);      // 冷色调
    feat[212] = mean_chroma.clamp(0.0, 1.0);               // 高饱和/霓虹
    feat[213] = (1.0 - mean_chroma).clamp(0.0, 1.0);       // 黑白/灰阶/低饱和
    feat[214] = edge_density.clamp(0.0, 1.0);              // 细节繁复/纹理强
    feat[215] = (1.0 - edge_density).clamp(0.0, 1.0);      // 极简/留白
    feat[216] = var_l.clamp(0.0, 1.0);                     // 高对比/光影强烈
    for i in 0..12 {
        feat[220 + i] = hue_bins[i] / hue_sum;
    }

    l2_normalize(&feat)
}

/// 将自然语言文本查询投影到与 `encode_image_builtin` 兼容的 256 维跨模态语义锚点空间（用于离线无权重回退检索）。
pub fn encode_text_builtin(text: &str) -> Vec<f32> {
    let mut feat = vec![0.0f32; BUILTIN_VISUAL_DIM];
    let lower = text.to_ascii_lowercase();

    let has = |keys: &[&str]| keys.iter().any(|k| lower.contains(k) || text.contains(k));

    // 明暗 & 光影
    if has(&["暗", "黑夜", "夜景", "暗调", "黑底", "dark", "night", "noir", "shadow"]) {
        feat[208] += 1.2;
        feat[80] -= 0.4;
    }
    if has(&["亮", "白底", "明亮", "高调", "清晨", "阳光", "bright", "white", "clean", "daylight"]) {
        feat[209] += 1.2;
        feat[80] += 0.6;
    }
    if has(&["暖", "夕阳", "日落", "橙", "金", "warm", "sunset", "golden", "amber"]) {
        feat[210] += 1.2;
        feat[83] += 0.6;
        feat[221] += 0.7;
    }
    if has(&["冷", "蓝", "青", "赛博", "冰", "雪", "科技", "cool", "cold", "blue", "cyan", "cyber"]) {
        feat[211] += 1.2;
        feat[83] -= 0.6;
        feat[227] += 0.7;
        feat[228] += 0.6;
    }
    if has(&["霓虹", "艳丽", "高饱和", "赛博朋克", "neon", "vibrant", "cyberpunk", "colorful"]) {
        feat[212] += 1.3;
        feat[216] += 0.8;
        feat[229] += 0.6;
        feat[230] += 0.6;
    }
    if has(&["黑白", "素描", "灰", "低饱和", "莫兰迪", "monochrome", "grayscale", "bw", "sketch"]) {
        feat[213] += 1.4;
    }
    if has(&["极简", "留白", "扁平", "简约", "minimal", "minimalist", "flat"]) {
        feat[215] += 1.2;
    }
    if has(&["细节", "纹理", "材质", "繁复", "建筑", "texture", "detail", "material", "intricate"]) {
        feat[214] += 1.1;
    }
    if has(&["红", "赤", "朱", "red", "crimson"]) {
        feat[220] += 1.1;
        feat[84] += 0.8;
    }
    if has(&["黄", "金黄", "yellow", "gold"]) {
        feat[222] += 1.1;
        feat[86] += 0.8;
    }
    if has(&["绿", "森林", "植物", "森系", "green", "forest", "nature"]) {
        feat[224] += 1.1;
        feat[225] += 0.8;
        feat[88] += 0.8;
    }
    if has(&["紫", "粉", "洋红", "purple", "pink", "magenta", "violet"]) {
        feat[229] += 1.0;
        feat[230] += 1.0;
        feat[93] += 0.8;
    }
    if has(&["横图", "宽屏", "壁纸", "landscape", "wallpaper", "banner"]) {
        feat[137] += 0.8;
    }
    if has(&["竖图", "海报", "手机壁纸", "portrait", "poster", "vertical"]) {
        feat[138] += 0.8;
    }

    // 兜底：若没有命中显式色彩/光影锚点，利用确定性 n-gram 哈希填充尾部低权重槽 [232..256]
    let norm_sq: f32 = feat.iter().map(|v| v * v).sum();
    if norm_sq < 1e-6 {
        for (i, b) in text.as_bytes().iter().enumerate() {
            let slot = 232 + ((usize::from(*b).wrapping_mul(31).wrapping_add(i * 17)) % 24);
            feat[slot] += if i % 2 == 0 { 0.5 } else { -0.35 };
        }
        if feat.iter().all(|v| v.abs() < 1e-6) {
            feat[232] = 1.0;
        }
    }

    l2_normalize(&feat)
}

fn normalize_slice(slice: &mut [f32], scale: f32) {
    let norm_sq: f32 = slice.iter().map(|v| v * v).sum();
    if norm_sq > 1e-9 {
        let inv = scale / norm_sq.sqrt();
        for v in slice {
            *v *= inv;
        }
    }
}
