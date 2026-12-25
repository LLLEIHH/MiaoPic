//! 纯 Rust PP-OCRv5 离线文字检测与识别流水线（配合 ONNX Runtime 执行 `ocr_det.onnx` + `ocr_rec.onnx`）。
//!
//! 职责：
//! 1. 解析官方 `PaddlePaddle/PP-OCRv5_*_rec_onnx` 的 `ocr_dict.yml`（`PostProcess.character_dict`）或纯文本 `dict.txt`；
//! 2. DBNet 文本检测前处理（等比缩放至 32 倍数 + BGR ImageNet 归一化）与连通域文本框提取 + 阅读顺序排序；
//! 3. SVTR/CTC 文本行裁剪缩放（固定高度 48）与贪心 CTC 解码输出中文/英文/日文文本行与置信度。

use std::collections::VecDeque;
use std::fs;
use std::path::Path;

use miaopic_core::media::DecodedImage;
use serde::Serialize;

use crate::onnx_runtime::OrtSessionHandle;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OcrTextBlock {
    pub text: String,
    pub confidence: f32,
    /// `[x, y, width, height]`（原图像素坐标）
    pub box_rect: [u32; 4],
}

#[derive(Debug, Clone)]
pub struct OcrDictionary {
    pub chars: Vec<String>,
}

impl OcrDictionary {
    /// 自动从模型目录加载 `ocr_dict.yml` 或 `dict.txt`。
    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let yml = dir.join("ocr_dict.yml");
        if yml.is_file() {
            let raw = fs::read_to_string(&yml).map_err(|e| format!("读取 ocr_dict.yml 失败: {e}"))?;
            let chars = parse_paddle_yaml_dict(&raw);
            if !chars.is_empty() {
                return Ok(Self { chars });
            }
        }
        let txt = dir.join("dict.txt");
        if txt.is_file() {
            let raw = fs::read_to_string(&txt).map_err(|e| format!("读取 dict.txt 失败: {e}"))?;
            let chars: Vec<String> = raw
                .lines()
                .map(|l| l.trim_end_matches('\r').to_string())
                .filter(|l| !l.is_empty())
                .collect();
            if !chars.is_empty() {
                return Ok(Self { chars });
            }
        }
        Err("模型目录中未找到有效的识字字典（ocr_dict.yml 或 dict.txt）".into())
    }
}

/// 解析官方 PaddleOCR `inference.yml` 中的 `character_dict:` 列表。
pub fn parse_paddle_yaml_dict(raw: &str) -> Vec<String> {
    let mut chars = Vec::new();
    let mut in_dict = false;
    for line in raw.lines() {
        let trimmed_end = line.trim_end_matches('\r');
        if !in_dict {
            if trimmed_end.trim() == "character_dict:" {
                in_dict = true;
            }
            continue;
        }
        // 遇到新的顶级或同级键时结束列表
        let trimmed = trimmed_end.trim_start();
        if let Some(rest) = trimmed.strip_prefix("- ") {
            let val = unquote_yaml_scalar(rest);
            chars.push(val);
        } else if trimmed == "-" {
            chars.push(" ".to_string());
        } else if !trimmed.is_empty() && !trimmed.starts_with('#') {
            break;
        }
    }
    chars
}

fn unquote_yaml_scalar(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].replace("''", "'");
    }
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        return inner
            .replace("\\\"", "\"")
            .replace("\\\\", "\\")
            .replace("\\t", "\t")
            .replace("\\n", "\n");
    }
    raw.to_string()
}

/// 对整张图片运行 PP-OCRv5 端到端文字检测 + 识别。
pub fn run_ppocr_v5(
    img: &DecodedImage,
    det_session: &OrtSessionHandle,
    rec_session: &OrtSessionHandle,
    dict: &OcrDictionary,
) -> Result<(String, Vec<OcrTextBlock>), String> {
    if img.width == 0 || img.height == 0 {
        return Ok((String::new(), Vec::new()));
    }

    // 整张图复用单个 SIMD Resizer 实例，避免每条文本框重复初始化 CPU 指令集调度器
    let mut resizer = fast_image_resize::Resizer::new();

    // 1. 文本行检测
    let (det_tensor, det_w, det_h) = prepare_det_tensor(&mut resizer, img, 960);
    let det_outs = det_session.run_f32(None, &det_tensor, &[1, 3, det_h as i64, det_w as i64])?;
    let prob_tensor = det_outs
        .first()
        .ok_or_else(|| "OCR 检测模型未返回概率图".to_string())?;
    let boxes = extract_text_boxes(&prob_tensor.data, det_w, det_h, img.width, img.height);

    // 若检测器未框出任何区域且图片本身就是细长单行文字图，尝试直接整图识别
    let candidates = if boxes.is_empty() && img.height <= 96 && img.width >= 32 {
        vec![[0, 0, img.width, img.height]]
    } else {
        boxes
    };

    // 2. 按宽度分桶批量 CTC 识别（最多 80 行；若 ONNX 模型批维固定为 1 则自动透明回退逐行推理）
    const MAX_OCR_REC_BATCH: usize = 8;
    let limited: Vec<(usize, [u32; 4])> = candidates.into_iter().take(80).enumerate().collect();
    let mut buckets: std::collections::BTreeMap<usize, Vec<(usize, [u32; 4], usize)>> =
        std::collections::BTreeMap::new();
    for (orig_idx, rect) in limited {
        let dst_w = rec_target_width(rect);
        let bucket_w = rec_bucket_width(dst_w);
        buckets
            .entry(bucket_w)
            .or_default()
            .push((orig_idx, rect, dst_w));
    }

    let mut decoded_blocks: Vec<(usize, OcrTextBlock)> = Vec::new();
    let mut batch_supported = true;

    for (bucket_w, items) in buckets {
        for chunk in items.chunks(MAX_OCR_REC_BATCH) {
            if batch_supported && chunk.len() > 1 {
                let batch_size = chunk.len();
                let batch_tensor = pack_rec_batch_tensor(&mut resizer, img, chunk, bucket_w);
                match rec_session.run_f32(
                    None,
                    &batch_tensor,
                    &[batch_size as i64, 3, 48, bucket_w as i64],
                ) {
                    Ok(rec_outs) => {
                        if let Some(logits) = rec_outs
                            .first()
                            .filter(|l| l.shape.len() >= 3 && l.shape[0] == batch_size as i64)
                        {
                            let timesteps = logits.shape[1].max(0) as usize;
                            let num_classes = logits.shape[2].max(0) as usize;
                            let per_sample = timesteps.saturating_mul(num_classes);
                            if per_sample > 0 && logits.data.len() >= batch_size * per_sample {
                                for (b_idx, &(orig_idx, rect, _)) in chunk.iter().enumerate() {
                                    let sample_logits =
                                        &logits.data[b_idx * per_sample..(b_idx + 1) * per_sample];
                                    let (text, conf) = ctc_greedy_decode(
                                        sample_logits,
                                        timesteps,
                                        num_classes,
                                        &dict.chars,
                                    );
                                    let cleaned = text.trim().to_string();
                                    if !cleaned.is_empty() && conf >= 0.45 {
                                        decoded_blocks.push((
                                            orig_idx,
                                            OcrTextBlock {
                                                text: cleaned,
                                                confidence: conf,
                                                box_rect: rect,
                                            },
                                        ));
                                    }
                                }
                                continue;
                            }
                        }
                        // 输出批维与请求不匹配，降级为单条模式重跑本批次
                        batch_supported = false;
                    }
                    Err(_) => {
                        // 模型不支持动态 batch > 1，降级为单条模式
                        batch_supported = false;
                    }
                }
            }

            // 单条路径（仅 1 个框，或模型不支持 batch > 1 时的安全兜底）
            for &(orig_idx, rect, _) in chunk {
                let (rec_tensor, rec_w) = prepare_rec_tensor(&mut resizer, img, rect);
                let rec_outs =
                    rec_session.run_f32(None, &rec_tensor, &[1, 3, 48, rec_w as i64])?;
                let Some(logits) = rec_outs.first() else {
                    continue;
                };
                if logits.shape.len() < 3 {
                    continue;
                }
                let timesteps = logits.shape[1].max(0) as usize;
                let num_classes = logits.shape[2].max(0) as usize;
                if timesteps == 0 || num_classes == 0 {
                    continue;
                }
                let (text, conf) =
                    ctc_greedy_decode(&logits.data, timesteps, num_classes, &dict.chars);
                let cleaned = text.trim().to_string();
                if !cleaned.is_empty() && conf >= 0.45 {
                    decoded_blocks.push((
                        orig_idx,
                        OcrTextBlock {
                            text: cleaned,
                            confidence: conf,
                            box_rect: rect,
                        },
                    ));
                }
            }
        }
    }

    decoded_blocks.sort_by_key(|(idx, _)| *idx);
    let blocks: Vec<OcrTextBlock> = decoded_blocks.into_iter().map(|(_, b)| b).collect();

    let full_text = blocks
        .iter()
        .map(|b| b.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    Ok((full_text, blocks))
}

/// DBNet 检测前处理：等比缩放（最长边 <= max_side，宽高向上对齐 32 的倍数），BGR + ImageNet 均值方差归一化。
fn prepare_det_tensor(
    resizer: &mut fast_image_resize::Resizer,
    img: &DecodedImage,
    max_side: u32,
) -> (Vec<f32>, usize, usize) {
    let orig_w = img.width.max(1) as f32;
    let orig_h = img.height.max(1) as f32;
    let scale = if orig_w.max(orig_h) > max_side as f32 {
        (max_side as f32) / orig_w.max(orig_h)
    } else {
        1.0
    };
    let dst_w = ((orig_w * scale).round() as usize).max(32).div_ceil(32) * 32;
    let dst_h = ((orig_h * scale).round() as usize).max(32).div_ceil(32) * 32;

    let resized = resize_rgba_bilinear_with(resizer, img, 0, 0, img.width, img.height, dst_w, dst_h);
    let plane = dst_w * dst_h;
    let mut tensor = vec![0.0f32; 3 * plane];
    // PaddleOCR DBNet: BGR order, mean=[0.485, 0.456, 0.406], std=[0.229, 0.224, 0.225]
    let mean = [0.485f32, 0.456, 0.406];
    let std = [0.229f32, 0.224, 0.225];

    for i in 0..plane {
        let r = resized[i * 4] as f32 / 255.0;
        let g = resized[i * 4 + 1] as f32 / 255.0;
        let b = resized[i * 4 + 2] as f32 / 255.0;
        tensor[i] = (b - mean[0]) / std[0];
        tensor[plane + i] = (g - mean[1]) / std[1];
        tensor[2 * plane + i] = (r - mean[2]) / std[2];
    }
    (tensor, dst_w, dst_h)
}

/// 从 DBNet 概率图中提取连通文本框，外扩 unclip 并按自然阅读顺序排序。
pub fn extract_text_boxes(
    prob_map: &[f32],
    map_w: usize,
    map_h: usize,
    orig_w: u32,
    orig_h: u32,
) -> Vec<[u32; 4]> {
    let total = map_w.saturating_mul(map_h);
    if total == 0 || prob_map.len() < total {
        return Vec::new();
    }

    let mut visited = vec![false; total];
    let mut raw_boxes: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut queue = VecDeque::new();

    for y in 0..map_h {
        for x in 0..map_w {
            let idx = y * map_w + x;
            if visited[idx] || prob_map[idx] <= 0.30 {
                continue;
            }
            visited[idx] = true;
            queue.push_back((x, y));
            let mut min_x = x;
            let mut max_x = x;
            let mut min_y = y;
            let mut max_y = y;
            let mut count = 0usize;
            let mut sum_score = 0.0f32;

            while let Some((cx, cy)) = queue.pop_front() {
                let ci = cy * map_w + cx;
                count += 1;
                sum_score += prob_map[ci];
                min_x = min_x.min(cx);
                max_x = max_x.max(cx);
                min_y = min_y.min(cy);
                max_y = max_y.max(cy);

                let neighbors = [
                    (cx.wrapping_sub(1), cy),
                    (cx + 1, cy),
                    (cx, cy.wrapping_sub(1)),
                    (cx, cy + 1),
                ];
                for (nx, ny) in neighbors {
                    if nx < map_w && ny < map_h {
                        let ni = ny * map_w + nx;
                        if !visited[ni] && prob_map[ni] > 0.30 {
                            visited[ni] = true;
                            queue.push_back((nx, ny));
                        }
                    }
                }
            }

            let bw = max_x - min_x + 1;
            let bh = max_y - min_y + 1;
            let mean_score = sum_score / (count.max(1) as f32);
            if count >= 12 && bw >= 4 && bh >= 4 && mean_score >= 0.45 {
                // DBNet 收缩框外扩（unclip 近似：按短边比例外扩）
                let pad_y = ((bh as f32) * 0.35).ceil() as usize + 2;
                let pad_x = ((bh as f32) * 0.45).ceil() as usize + 3;
                let x0 = min_x.saturating_sub(pad_x);
                let y0 = min_y.saturating_sub(pad_y);
                let x1 = (max_x + pad_x + 1).min(map_w);
                let y1 = (max_y + pad_y + 1).min(map_h);
                raw_boxes.push((x0, y0, x1, y1));
            }
        }
    }

    let sx = (orig_w as f32) / (map_w as f32);
    let sy = (orig_h as f32) / (map_h as f32);
    let boxes: Vec<[u32; 4]> = raw_boxes
        .into_iter()
        .filter_map(|(x0, y0, x1, y1)| {
            let ox = ((x0 as f32) * sx).floor().clamp(0.0, (orig_w - 1) as f32) as u32;
            let oy = ((y0 as f32) * sy).floor().clamp(0.0, (orig_h - 1) as f32) as u32;
            let ox1 = ((x1 as f32) * sx).ceil().clamp(1.0, orig_w as f32) as u32;
            let oy1 = ((y1 as f32) * sy).ceil().clamp(1.0, orig_h as f32) as u32;
            let ow = ox1.saturating_sub(ox);
            let oh = oy1.saturating_sub(oy);
            if ow >= 6 && oh >= 6 {
                Some([ox, oy, ow, oh])
            } else {
                None
            }
        })
        .collect();

    // 先按严格全序 (y, x) 排序后按行容差聚类，再对每行严格按 (x, y) 排序（满足 driftsort 严格弱序）
    sort_boxes_reading_order(boxes)
}

pub(crate) fn sort_boxes_reading_order(mut boxes: Vec<[u32; 4]>) -> Vec<[u32; 4]> {
    boxes.sort_unstable_by(|a, b| a[1].cmp(&b[1]).then_with(|| a[0].cmp(&b[0])));
    let mut lines: Vec<Vec<[u32; 4]>> = Vec::new();
    let mut line_anchor_y: u32 = 0;
    let mut line_min_h: u32 = 0;
    for b in boxes {
        let same_line = if lines.is_empty() {
            false
        } else {
            let tol = (line_min_h.min(b[3]) / 2).max(8);
            b[1].saturating_sub(line_anchor_y) <= tol
        };
        if same_line {
            line_min_h = line_min_h.min(b[3]);
            if let Some(cur) = lines.last_mut() {
                cur.push(b);
            }
        } else {
            line_anchor_y = b[1];
            line_min_h = b[3];
            lines.push(vec![b]);
        }
    }
    let mut ordered = Vec::new();
    for mut line in lines {
        line.sort_unstable_by(|a, b| a[0].cmp(&b[0]).then_with(|| a[1].cmp(&b[1])));
        ordered.extend(line);
    }
    ordered
}

fn rec_target_width(rect: [u32; 4]) -> usize {
    let [_, _, rw, rh] = rect;
    let aspect = (rw.max(1) as f32) / (rh.max(1) as f32);
    ((48.0 * aspect).ceil() as usize).clamp(32, 640)
}

fn rec_bucket_width(dst_w: usize) -> usize {
    dst_w.div_ceil(64).saturating_mul(64).clamp(64, 640)
}

/// PP-OCRv5 识别前处理：固定高度 48，等比宽度上限 640，BGR `(v/255 - 0.5)/0.5`。
fn prepare_rec_tensor(
    resizer: &mut fast_image_resize::Resizer,
    img: &DecodedImage,
    rect: [u32; 4],
) -> (Vec<f32>, usize) {
    let [rx, ry, rw, rh] = rect;
    let dst_h = 48usize;
    let dst_w = rec_target_width(rect);

    let resized = resize_rgba_bilinear_with(resizer, img, rx, ry, rw, rh, dst_w, dst_h);
    let plane = dst_w * dst_h;
    let mut tensor = vec![0.0f32; 3 * plane];
    for i in 0..plane {
        let r = resized[i * 4] as f32 / 255.0;
        let g = resized[i * 4 + 1] as f32 / 255.0;
        let b = resized[i * 4 + 2] as f32 / 255.0;
        tensor[i] = (b - 0.5) / 0.5;
        tensor[plane + i] = (g - 0.5) / 0.5;
        tensor[2 * plane + i] = (r - 0.5) / 0.5;
    }
    (tensor, dst_w)
}

/// 将同宽桶内的多条文本行打包为 `[B, 3, 48, bucket_w]` NCHW 批次张量（右侧零填充对应归一化中性灰）。
fn pack_rec_batch_tensor(
    resizer: &mut fast_image_resize::Resizer,
    img: &DecodedImage,
    items: &[(usize, [u32; 4], usize)],
    bucket_w: usize,
) -> Vec<f32> {
    let dst_h = 48usize;
    let plane = bucket_w * dst_h;
    let sample_stride = 3 * plane;
    let mut batch = vec![0.0f32; items.len() * sample_stride];
    for (b_idx, &(_, [rx, ry, rw, rh], dst_w)) in items.iter().enumerate() {
        let w = dst_w.min(bucket_w);
        let resized = resize_rgba_bilinear_with(resizer, img, rx, ry, rw, rh, w, dst_h);
        let sample = &mut batch[b_idx * sample_stride..(b_idx + 1) * sample_stride];
        for y in 0..dst_h {
            let src_row = y * w;
            let dst_row = y * bucket_w;
            for x in 0..w {
                let s = (src_row + x) * 4;
                let d = dst_row + x;
                let r = resized[s] as f32 / 255.0;
                let g = resized[s + 1] as f32 / 255.0;
                let b = resized[s + 2] as f32 / 255.0;
                sample[d] = (b - 0.5) / 0.5;
                sample[plane + d] = (g - 0.5) / 0.5;
                sample[2 * plane + d] = (r - 0.5) / 0.5;
            }
        }
    }
    batch
}

/// CTC 贪心解码：跳过 blank (0)、合并连续重复字符并映射字典，同时返回平均置信度。
pub fn ctc_greedy_decode(
    logits: &[f32],
    timesteps: usize,
    num_classes: usize,
    dict: &[String],
) -> (String, f32) {
    let mut out = String::new();
    let mut prev_idx: usize = 0;
    let mut conf_sum = 0.0f32;
    let mut conf_cnt = 0usize;

    for t in 0..timesteps {
        let base = t * num_classes;
        if base + num_classes > logits.len() {
            break;
        }
        let slice = &logits[base..base + num_classes];
        let mut best_i = 0usize;
        let mut best_v = f32::NEG_INFINITY;
        for (i, &v) in slice.iter().enumerate() {
            if v > best_v {
                best_v = v;
                best_i = i;
            }
        }
        if best_i != 0 && best_i != prev_idx {
            let char_idx = best_i - 1;
            if let Some(ch) = dict.get(char_idx) {
                out.push_str(ch);
                // 兼容已 softmax 概率或 raw logits
                let prob = if (0.0..=1.0).contains(&best_v) {
                    best_v
                } else {
                    1.0 / (1.0 + (-best_v).exp())
                };
                conf_sum += prob;
                conf_cnt += 1;
            }
        }
        prev_idx = best_i;
    }

    let mean_conf = if conf_cnt > 0 {
        conf_sum / (conf_cnt as f32)
    } else {
        0.0
    };
    (out, mean_conf)
}

/// 通用 SIMD 双线性缩放（基于 `fast_image_resize`，同时复用于视觉编码与 OCR 裁剪，较标量循环提速 10–30×）。
pub fn resize_rgba_bilinear(
    img: &DecodedImage,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let mut resizer = fast_image_resize::Resizer::new();
    resize_rgba_bilinear_with(&mut resizer, img, src_x, src_y, src_w, src_h, dst_w, dst_h)
}

#[allow(clippy::too_many_arguments)]
fn resize_rgba_bilinear_with(
    resizer: &mut fast_image_resize::Resizer,
    img: &DecodedImage,
    src_x: u32,
    src_y: u32,
    src_w: u32,
    src_h: u32,
    dst_w: usize,
    dst_h: usize,
) -> Vec<u8> {
    let total_bytes = dst_w.saturating_mul(dst_h).saturating_mul(4);
    let iw = img.width as usize;
    let ih = img.height as usize;
    if iw == 0 || ih == 0 || src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return vec![0u8; total_bytes];
    }
    let sx0 = (src_x as usize).min(iw - 1);
    let sy0 = (src_y as usize).min(ih - 1);
    let sw = (src_w as usize).min(iw - sx0).max(1);
    let sh = (src_h as usize).min(ih - sy0).max(1);

    if let Ok(src_view) = fast_image_resize::images::ImageRef::new(
        img.width,
        img.height,
        &img.rgba,
        fast_image_resize::PixelType::U8x4,
    ) {
        let mut dst_img = fast_image_resize::images::Image::new(
            dst_w as u32,
            dst_h as u32,
            fast_image_resize::PixelType::U8x4,
        );
        let opts = fast_image_resize::ResizeOptions::new()
            .resize_alg(fast_image_resize::ResizeAlg::Convolution(
                fast_image_resize::FilterType::Bilinear,
            ))
            .crop(sx0 as f64, sy0 as f64, sw as f64, sh as f64);
        if resizer.resize(&src_view, &mut dst_img, Some(&opts)).is_ok() {
            return dst_img.into_vec();
        }
    }

    // 安全兜底（极端非法尺寸回退标量实现）
    let mut out = vec![0u8; total_bytes];
    let scale_x = (sw as f32) / (dst_w as f32);
    let scale_y = (sh as f32) / (dst_h as f32);
    for dy in 0..dst_h {
        let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f32);
        let y0 = fy.floor() as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = fy - (y0 as f32);
        for dx in 0..dst_w {
            let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f32);
            let x0 = fx.floor() as usize;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = fx - (x0 as f32);
            let p00 = ((sy0 + y0) * iw + (sx0 + x0)) * 4;
            let p10 = ((sy0 + y0) * iw + (sx0 + x1)) * 4;
            let p01 = ((sy0 + y1) * iw + (sx0 + x0)) * 4;
            let p11 = ((sy0 + y1) * iw + (sx0 + x1)) * 4;
            let dst_idx = (dy * dst_w + dx) * 4;
            for c in 0..4 {
                let v00 = img.rgba[p00 + c] as f32;
                let v10 = img.rgba[p10 + c] as f32;
                let v01 = img.rgba[p01 + c] as f32;
                let v11 = img.rgba[p11 + c] as f32;
                let top = v00 + (v10 - v00) * wx;
                let bot = v01 + (v11 - v01) * wx;
                out[dst_idx + c] = (top + (bot - top) * wy).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_paddle_yaml_dict_extracts_characters() {
        let sample = "PostProcess:\n  name: CTCLabelDecode\n  character_dict:\n  - 妙\n  - 图\n  - 'A'\n  - \"!\"\nNextSection:\n  foo: bar\n";
        let chars = parse_paddle_yaml_dict(sample);
        assert_eq!(chars, vec!["妙", "图", "A", "!"]);
    }

    #[test]
    fn ctc_greedy_decode_collapses_repeats_and_blanks() {
        let dict: Vec<String> = ["妙", "图", "库"].iter().map(|s| (*s).to_string()).collect();
        // classes: 0=blank, 1=妙, 2=图, 3=库
        // sequence: 1, 1, 0, 2, 3, 3 -> "妙图库"
        let logits = vec![
            0.05, 0.90, 0.03, 0.02, // 1
            0.05, 0.88, 0.04, 0.03, // 1 (repeat)
            0.92, 0.03, 0.03, 0.02, // 0 (blank)
            0.05, 0.05, 0.85, 0.05, // 2
            0.02, 0.03, 0.05, 0.90, // 3
            0.02, 0.03, 0.05, 0.89, // 3 (repeat)
        ];
        let (text, conf) = ctc_greedy_decode(&logits, 6, 4, &dict);
        assert_eq!(text, "妙图库");
        assert!(conf > 0.85);
    }

    #[test]
    fn extract_text_boxes_finds_connected_region() {
        let w = 64;
        let h = 32;
        let mut map = vec![0.0f32; w * h];
        for y in 10..18 {
            for x in 8..36 {
                map[y * w + x] = 0.85;
            }
        }
        let boxes = extract_text_boxes(&map, w, h, 128, 64);
        assert_eq!(boxes.len(), 1);
        assert!(boxes[0][2] > 40);
        assert!(boxes[0][3] > 12);
    }

    #[test]
    fn sort_boxes_reading_order_handles_skewed_boxes_without_panic() {
        // 构造经典非传递链：每对相邻框 y 差 < min_h/2，但首尾差 >= min_h/2
        let mut boxes = Vec::new();
        for i in 0..40u32 {
            boxes.push([(40 - i) * 15, i * 6, 30, 20]);
        }
        let sorted = sort_boxes_reading_order(boxes);
        assert_eq!(sorted.len(), 40);
        // 两行文本应先排顶行再排底行，行内按 X 递增
        let two_lines = sort_boxes_reading_order(vec![
            [120, 42, 40, 20],
            [20, 40, 40, 20],
            [100, 12, 40, 20],
            [10, 10, 40, 20],
        ]);
        assert_eq!(two_lines[0][0], 10);
        assert_eq!(two_lines[1][0], 100);
        assert_eq!(two_lines[2][0], 20);
        assert_eq!(two_lines[3][0], 120);
    }

    #[test]
    fn rec_bucket_batch_packing_and_reused_resizer_match_single_path() {
        assert_eq!(rec_bucket_width(32), 64);
        assert_eq!(rec_bucket_width(64), 64);
        assert_eq!(rec_bucket_width(65), 128);
        assert_eq!(rec_bucket_width(640), 640);

        let img = DecodedImage {
            width: 80,
            height: 40,
            rgba: [64u8, 128, 255, 255].repeat(80 * 40),
            has_alpha: false,
        };
        let rect = [4, 4, 40, 20];
        let dst_w = rec_target_width(rect);
        let bucket_w = rec_bucket_width(dst_w);
        assert!(bucket_w >= dst_w);

        let mut resizer = fast_image_resize::Resizer::new();
        let single_via_reused = resize_rgba_bilinear_with(&mut resizer, &img, 4, 4, 40, 20, dst_w, 48);
        let single_fresh = resize_rgba_bilinear(&img, 4, 4, 40, 20, dst_w, 48);
        assert_eq!(single_via_reused, single_fresh);

        let (single_tensor, _) = prepare_rec_tensor(&mut resizer, &img, rect);
        let items = vec![(0usize, rect, dst_w), (1usize, rect, dst_w)];
        let batch = pack_rec_batch_tensor(&mut resizer, &img, &items, bucket_w);
        let sample_stride = 3 * 48 * bucket_w;
        assert_eq!(batch.len(), 2 * sample_stride);
        // 两个相同框打包后的前 dst_w 列必须与单条张量一致，右侧填充列为 0.0
        for b in 0..2 {
            let sample = &batch[b * sample_stride..(b + 1) * sample_stride];
            for y in 0..48 {
                for x in 0..dst_w {
                    assert!(
                        (sample[y * bucket_w + x] - single_tensor[y * dst_w + x]).abs() < 1e-6
                    );
                }
                for &v in &sample[y * bucket_w + dst_w..y * bucket_w + bucket_w] {
                    assert_eq!(v, 0.0);
                }
            }
        }
    }
}
