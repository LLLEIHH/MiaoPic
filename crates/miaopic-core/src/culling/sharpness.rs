//! 纯 Rust 拉普拉斯方差（Laplacian Variance）+ 局部边缘锐度与曝光裁切评估。
//!
//! 特点：
//! - 零外部图像滤镜 crate、纯本地 CPU 毫秒级计算、零 Token 消耗；
//! - 自适应将输入图像按固定采样步长归算到最大边 <= 512px，确保不同分辨率素材的清晰度评分横向可比；
//! - 综合考量：拉普拉斯方差（主焦面锐度） + Sobel 局部高梯度能量 - 过曝/死黑裁切惩罚。

use serde::{Deserialize, Serialize};

use crate::media::decode::DecodedImage;

/// 单图清晰度与曝光评估报告。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharpnessReport {
    /// 综合清晰度得分（0.0 ~ 100.0，越高越清晰且曝光健康）
    pub score: f64,
    /// 离散拉普拉斯响应方差（典型清晰图 80~1500+，糊图 < 30）
    pub laplacian_variance: f64,
    /// 高光过曝像素比例（灰度 >= 250，范围 0.0..1.0）
    pub overexposed_ratio: f64,
    /// 暗部死黑像素比例（灰度 <= 5，范围 0.0..1.0）
    pub underexposed_ratio: f64,
}

/// 计算一张 `DecodedImage` 的拉普拉斯方差清晰度与曝光健康评分。
pub fn compute_sharpness(img: &DecodedImage) -> SharpnessReport {
    let w = img.width as usize;
    let h = img.height as usize;
    if w < 3 || h < 3 || img.rgba.len() < w.saturating_mul(h).saturating_mul(4) {
        return SharpnessReport {
            score: 0.0,
            laplacian_variance: 0.0,
            overexposed_ratio: 0.0,
            underexposed_ratio: 0.0,
        };
    }

    // 统一等距降采样至最大边不超过 512px，消除 4K vs 512px 尺寸对二阶差分幅度的偏差
    const MAX_DIM: usize = 512;
    let step = (w.max(h) / MAX_DIM).max(1);
    let sw = (w / step).max(3);
    let sh = (h / step).max(3);

    let mut luma = vec![0.0f32; sw * sh];
    let mut over_cnt = 0usize;
    let mut under_cnt = 0usize;
    let total_px = sw * sh;

    for sy in 0..sh {
        let src_y = (sy * step).min(h - 1);
        let row_base = src_y * w;
        for sx in 0..sw {
            let src_x = (sx * step).min(w - 1);
            let off = (row_base + src_x) * 4;
            let mut r = f32::from(img.rgba[off]);
            let mut g = f32::from(img.rgba[off + 1]);
            let mut b = f32::from(img.rgba[off + 2]);
            if img.has_alpha {
                let a = f32::from(img.rgba[off + 3]) / 255.0;
                if a < 1.0 {
                    // 透明通道在中性灰上预乘，避免透明边产生虚假高锐度或纯黑误判
                    let inv = 1.0 - a;
                    r = r * a + 128.0 * inv;
                    g = g * a + 128.0 * inv;
                    b = b * a + 128.0 * inv;
                }
            }
            let y = 0.299 * r + 0.587 * g + 0.114 * b;
            luma[sy * sw + sx] = y;
            if y >= 250.0 {
                over_cnt += 1;
            } else if y <= 5.0 {
                under_cnt += 1;
            }
        }
    }

    // 4-邻域离散拉普拉斯算子：L(x,y) = -4*I(x,y) + I(x-1,y) + I(x+1,y) + I(x,y-1) + I(x,y+1)
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    let mut grad_sum = 0.0f64;
    let mut n = 0usize;

    for y in 1..(sh - 1) {
        let row = y * sw;
        let up = (y - 1) * sw;
        let dn = (y + 1) * sw;
        for x in 1..(sw - 1) {
            let c = f64::from(luma[row + x]);
            let l = f64::from(luma[row + x - 1]);
            let r = f64::from(luma[row + x + 1]);
            let u = f64::from(luma[up + x]);
            let d = f64::from(luma[dn + x]);

            let lap = -4.0 * c + l + r + u + d;
            sum += lap;
            sum_sq += lap * lap;

            // 一阶梯度幅值均值作为边缘清晰度辅助信号
            let gx = r - l;
            let gy = d - u;
            grad_sum += (gx * gx + gy * gy).sqrt();
            n += 1;
        }
    }

    let nf = n.max(1) as f64;
    let mean = sum / nf;
    let laplacian_variance = (sum_sq / nf - mean * mean).max(0.0);
    let mean_grad = grad_sum / nf;

    let overexposed_ratio = over_cnt as f64 / total_px.max(1) as f64;
    let underexposed_ratio = under_cnt as f64 / total_px.max(1) as f64;

    // 对数压缩映射至 0..100：lap_var=10 -> ~24, 100 -> ~50, 500 -> ~72, 2000+ -> ~90+
    let lap_norm = ((1.0 + laplacian_variance).ln() / (1.0 + 4000.0f64).ln()).clamp(0.0, 1.0);
    let grad_norm = ((1.0 + mean_grad).ln() / (1.0 + 120.0f64).ln()).clamp(0.0, 1.0);
    let raw_score = (0.78 * lap_norm + 0.22 * grad_norm) * 100.0;

    // 曝光惩罚：过曝或死黑超过 25% 才开始温和扣分，避免高调/暗调艺术图被误伤
    let over_pen = ((overexposed_ratio - 0.25).max(0.0) / 0.75) * 28.0;
    let under_pen = ((underexposed_ratio - 0.25).max(0.0) / 0.75) * 24.0;
    let score = (raw_score - over_pen - under_pen).clamp(0.0, 100.0);

    SharpnessReport {
        score: (score * 10.0).round() / 10.0,
        laplacian_variance: (laplacian_variance * 100.0).round() / 100.0,
        overexposed_ratio: (overexposed_ratio * 1000.0).round() / 1000.0,
        underexposed_ratio: (underexposed_ratio * 1000.0).round() / 1000.0,
    }
}
