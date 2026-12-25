//! 纯 Rust 轻量分词器（支持 SigLIP2 Gemma `tokenizer.model` SentencePiece Protobuf 与 HuggingFace `tokenizer.json`）。
//!
//! - 零外部 `tokenizers` crate 依赖，保持离线 `.cargo-vendor` 与 GPL-3.0 洁净；
//! - 支持中文、英文与多语言 UTF-8 字节回退（`<0xXX>`），严格输出固定长度 `max_len`（SigLIP2 默认 64）的 `i64` token IDs。

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

pub struct LocalTokenizer {
    /// 合并单表存储 `piece -> (token_id, unigram_score)`，消除 256K 词表双 `HashMap` 重复键开销（节省 ~30–50 MB 内存）。
    vocab: HashMap<String, (i64, f32)>,
    has_scores: bool,
    byte_tokens: [Option<i64>; 256],
    max_piece_bytes: usize,
    pub pad_id: i64,
    pub eos_id: i64,
    pub unk_id: i64,
    pub max_length: usize,
    pub lowercase: bool,
    pub uses_sentencepiece_space: bool,
}

impl LocalTokenizer {
    /// 自动从模型目录加载 `tokenizer.model`（优先，体积小加载快）或 `tokenizer.json`。
    pub fn load_from_dir(dir: &Path) -> Result<Self, String> {
        let spm_path = dir.join("tokenizer.model");
        if spm_path.is_file() {
            return Self::load_sentencepiece(&spm_path);
        }
        let json_path = dir.join("tokenizer.json");
        if json_path.is_file() {
            return Self::load_hf_json(&json_path);
        }
        Err("模型目录中缺少 tokenizer.model 或 tokenizer.json".into())
    }

    /// 解析 SentencePiece `.model` 二进制 Protobuf（`ModelProto { repeated SentencePiece pieces = 1; }`）。
    pub fn load_sentencepiece(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取 tokenizer.model 失败: {e}"))?;
        let pieces = parse_sentencepiece_model(&bytes)?;
        if pieces.is_empty() {
            return Err("tokenizer.model 未解析到词表条目".into());
        }

        let mut vocab = HashMap::with_capacity(pieces.len());
        let mut byte_tokens = [None; 256];
        let mut max_piece_bytes = 1usize;
        let mut pad_id = 0i64;
        let mut eos_id = 1i64;
        let mut unk_id = 3i64;

        for (idx, (piece, score)) in pieces.into_iter().enumerate() {
            let id = idx as i64;
            match piece.as_str() {
                "<pad>" => pad_id = id,
                "<eos>" | "</s>" => eos_id = id,
                "<unk>" => unk_id = id,
                _ => {}
            }
            if let Some(b) = parse_byte_token(&piece) {
                byte_tokens[b as usize] = Some(id);
            }
            if piece.len() > max_piece_bytes && piece.len() <= 64 {
                max_piece_bytes = piece.len();
            }
            let safe_score = if score.is_finite() { score } else { -20.0 };
            vocab.insert(piece, (id, safe_score));
        }

        Ok(Self {
            vocab,
            has_scores: true,
            byte_tokens,
            max_piece_bytes,
            pad_id,
            eos_id,
            unk_id,
            max_length: 64,
            lowercase: true,
            uses_sentencepiece_space: true,
        })
    }

    /// 解析 HuggingFace `tokenizer.json`（兼容自定义 BPE / Unigram / WordPiece 模型）。
    pub fn load_hf_json(path: &Path) -> Result<Self, String> {
        let raw = fs::read_to_string(path).map_err(|e| format!("读取 tokenizer.json 失败: {e}"))?;
        let root: Value =
            serde_json::from_str(&raw).map_err(|e| format!("解析 tokenizer.json 失败: {e}"))?;

        let mut vocab = HashMap::new();
        let mut has_scores = false;
        let mut byte_tokens = [None; 256];
        let mut max_piece_bytes = 1usize;

        if let Some(v_obj) = root.pointer("/model/vocab").and_then(Value::as_object) {
            vocab.reserve(v_obj.len());
            for (piece, id_v) in v_obj {
                if let Some(id) = id_v.as_i64() {
                    if let Some(b) = parse_byte_token(piece) {
                        byte_tokens[b as usize] = Some(id);
                    }
                    if piece.len() > max_piece_bytes && piece.len() <= 64 {
                        max_piece_bytes = piece.len();
                    }
                    vocab.insert(piece.clone(), (id, -5.0));
                }
            }
        } else if let Some(v_arr) = root.pointer("/model/vocab").and_then(Value::as_array) {
            vocab.reserve(v_arr.len());
            has_scores = true;
            for (idx, item) in v_arr.iter().enumerate() {
                if let Some(pair) = item.as_array() {
                    if let Some(piece) = pair.first().and_then(Value::as_str) {
                        let id = idx as i64;
                        let raw_score = pair.get(1).and_then(Value::as_f64).unwrap_or(-5.0) as f32;
                        let score = if raw_score.is_finite() { raw_score } else { -20.0 };
                        if let Some(b) = parse_byte_token(piece) {
                            byte_tokens[b as usize] = Some(id);
                        }
                        if piece.len() > max_piece_bytes && piece.len() <= 64 {
                            max_piece_bytes = piece.len();
                        }
                        vocab.insert(piece.to_string(), (id, score));
                    }
                }
            }
        }

        let mut pad_id = vocab.get("<pad>").map(|&(id, _)| id).unwrap_or(0);
        let mut eos_id = vocab
            .get("<eos>")
            .or_else(|| vocab.get("</s>"))
            .or_else(|| vocab.get("<|endoftext|>"))
            .map(|&(id, _)| id)
            .unwrap_or(1);
        let mut unk_id = vocab.get("<unk>").map(|&(id, _)| id).unwrap_or(3);

        if let Some(added) = root.get("added_tokens").and_then(Value::as_array) {
            for t in added {
                if let (Some(id), Some(content)) = (
                    t.get("id").and_then(Value::as_i64),
                    t.get("content").and_then(Value::as_str),
                ) {
                    match content {
                        "<pad>" => pad_id = id,
                        "<eos>" | "</s>" | "<|endoftext|>" => eos_id = id,
                        "<unk>" => unk_id = id,
                        _ => {}
                    }
                    vocab.insert(content.to_string(), (id, -5.0));
                }
            }
        }

        let max_length = root
            .pointer("/padding/strategy/Fixed")
            .and_then(Value::as_u64)
            .map(|n| n.clamp(16, 512) as usize)
            .unwrap_or(64);

        let uses_sp = vocab.keys().any(|k| k.starts_with('\u{2581}'));

        if vocab.is_empty() {
            return Err("tokenizer.json 词表为空".into());
        }

        Ok(Self {
            vocab,
            has_scores,
            byte_tokens,
            max_piece_bytes,
            pad_id,
            eos_id,
            unk_id,
            max_length,
            lowercase: true,
            uses_sentencepiece_space: uses_sp,
        })
    }

    /// 编码文本为定长 `max_length` 的 `i64` token ID 序列（末尾追加 `<eos>`，右侧 `<pad>` 补齐）。
    pub fn encode_fixed(&self, text: &str) -> Vec<i64> {
        let mut norm = text.trim().to_string();
        if self.lowercase {
            norm = norm.to_lowercase();
        }
        // SigLIP2 / SentencePiece 将空格替换为 ▁ (U+2581)
        let prepared = if self.uses_sentencepiece_space {
            let collapsed = norm.split_whitespace().collect::<Vec<_>>().join(" ");
            collapsed.replace(' ', "\u{2581}")
        } else {
            norm
        };

        let mut ids = if self.has_scores {
            self.encode_viterbi(&prepared)
        } else {
            self.encode_greedy(&prepared)
        };

        let max_content = self.max_length.saturating_sub(1);
        if ids.len() > max_content {
            ids.truncate(max_content);
        }
        ids.push(self.eos_id);
        while ids.len() < self.max_length {
            ids.push(self.pad_id);
        }
        ids
    }

    fn encode_viterbi(&self, s: &str) -> Vec<i64> {
        let n = s.len();
        if n == 0 {
            return Vec::new();
        }
        let mut best_score = vec![f32::NEG_INFINITY; n + 1];
        let mut prev_pos = vec![0usize; n + 1];
        let mut prev_id = vec![self.unk_id; n + 1];
        let mut is_byte_fallback = vec![false; n + 1];
        best_score[0] = 0.0;

        for i in 0..n {
            if !best_score[i].is_finite() || !s.is_char_boundary(i) {
                continue;
            }
            let max_end = (i + self.max_piece_bytes).min(n);
            let mut matched_any = false;

            let mut j = i + 1;
            while j <= max_end {
                if s.is_char_boundary(j) {
                    let sub = &s[i..j];
                    if let Some(&(id, sc)) = self.vocab.get(sub) {
                        let cand = best_score[i] + sc;
                        if cand > best_score[j] {
                            best_score[j] = cand;
                            prev_pos[j] = i;
                            prev_id[j] = id;
                            is_byte_fallback[j] = false;
                        }
                        matched_any = true;
                    }
                }
                j += 1;
            }

            if !matched_any {
                let ch = s[i..].chars().next().unwrap();
                let next_i = i + ch.len_utf8();
                let cand = best_score[i] - 20.0;
                if cand > best_score[next_i] {
                    best_score[next_i] = cand;
                    prev_pos[next_i] = i;
                    prev_id[next_i] = self.unk_id;
                    is_byte_fallback[next_i] = true;
                }
            }
        }

        // 回溯路径
        let mut chunks: Vec<(usize, usize, i64, bool)> = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let p = prev_pos[cur];
            chunks.push((p, cur, prev_id[cur], is_byte_fallback[cur]));
            if p == cur {
                break;
            }
            cur = p;
        }
        chunks.reverse();

        let mut ids = Vec::with_capacity(chunks.len());
        for (start, end, id, fallback) in chunks {
            if fallback {
                for &b in &s.as_bytes()[start..end] {
                    ids.push(self.byte_tokens[b as usize].unwrap_or(self.unk_id));
                }
            } else {
                ids.push(id);
            }
        }
        ids
    }

    fn encode_greedy(&self, s: &str) -> Vec<i64> {
        let mut ids = Vec::new();
        let mut i = 0;
        let n = s.len();
        while i < n {
            let max_end = (i + self.max_piece_bytes).min(n);
            let mut found = None;
            let mut j = max_end;
            while j > i {
                if s.is_char_boundary(j) {
                    if let Some(&(id, _)) = self.vocab.get(&s[i..j]) {
                        found = Some((j, id));
                        break;
                    }
                }
                j -= 1;
            }
            if let Some((next_i, id)) = found {
                ids.push(id);
                i = next_i;
            } else {
                let ch = s[i..].chars().next().unwrap();
                let next_i = i + ch.len_utf8();
                for &b in &s.as_bytes()[i..next_i] {
                    ids.push(self.byte_tokens[b as usize].unwrap_or(self.unk_id));
                }
                i = next_i;
            }
        }
        ids
    }
}

fn parse_byte_token(piece: &str) -> Option<u8> {
    if piece.len() == 6 && piece.starts_with("<0x") && piece.ends_with('>') {
        u8::from_str_radix(&piece[3..5], 16).ok()
    } else {
        None
    }
}

/// 最小化 Protobuf 解析器：提取 SentencePiece `ModelProto.pieces`（field 1, length-delimited）。
fn parse_sentencepiece_model(data: &[u8]) -> Result<Vec<(String, f32)>, String> {
    let mut pieces = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let (tag, next) = read_varint(data, pos)?;
        pos = next;
        let field_no = tag >> 3;
        let wire_type = tag & 0x07;
        match wire_type {
            0 => {
                let (_, n) = read_varint(data, pos)?;
                pos = n;
            }
            1 => {
                pos = pos.checked_add(8).filter(|&p| p <= data.len()).ok_or("protobuf 越界")?;
            }
            2 => {
                let (len, n) = read_varint(data, pos)?;
                let end = n
                    .checked_add(len as usize)
                    .filter(|&p| p <= data.len())
                    .ok_or("protobuf length-delimited 越界")?;
                if field_no == 1 {
                    let (piece, score) = parse_sentencepiece_entry(&data[n..end])?;
                    pieces.push((piece, score));
                }
                pos = end;
            }
            5 => {
                pos = pos.checked_add(4).filter(|&p| p <= data.len()).ok_or("protobuf 越界")?;
            }
            _ => return Err(format!("不支持的 protobuf wire_type={wire_type}")),
        }
    }
    Ok(pieces)
}

fn parse_sentencepiece_entry(buf: &[u8]) -> Result<(String, f32), String> {
    let mut piece = String::new();
    let mut score = 0.0f32;
    let mut pos = 0usize;
    while pos < buf.len() {
        let (tag, next) = read_varint(buf, pos)?;
        pos = next;
        let field_no = tag >> 3;
        let wire_type = tag & 0x07;
        match (field_no, wire_type) {
            (1, 2) => {
                let (len, n) = read_varint(buf, pos)?;
                let end = n
                    .checked_add(len as usize)
                    .filter(|&p| p <= buf.len())
                    .ok_or("piece 字符串越界")?;
                piece = String::from_utf8_lossy(&buf[n..end]).into_owned();
                pos = end;
            }
            (2, 5) => {
                if pos + 4 > buf.len() {
                    return Err("score float 越界".into());
                }
                score = f32::from_le_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]]);
                pos += 4;
            }
            (_, 0) => {
                let (_, n) = read_varint(buf, pos)?;
                pos = n;
            }
            (_, 1) => pos = (pos + 8).min(buf.len()),
            (_, 2) => {
                let (len, n) = read_varint(buf, pos)?;
                pos = n.saturating_add(len as usize).min(buf.len());
            }
            (_, 5) => pos = (pos + 4).min(buf.len()),
            _ => break,
        }
    }
    Ok((piece, score))
}

fn read_varint(data: &[u8], mut pos: usize) -> Result<(u64, usize), String> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while pos < data.len() {
        let b = data[pos];
        pos += 1;
        val |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Ok((val, pos));
        }
        shift += 7;
        if shift >= 64 {
            return Err("protobuf varint 溢出".into());
        }
    }
    Err("protobuf varint 意外结束".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_sp_entry(piece: &str, score: f32) -> Vec<u8> {
        let mut inner = Vec::new();
        inner.push(0x0A); // field 1, wire 2
        inner.push(piece.len() as u8);
        inner.extend_from_slice(piece.as_bytes());
        inner.push(0x15); // field 2, wire 5 (fixed32)
        inner.extend_from_slice(&score.to_le_bytes());

        let mut out = Vec::new();
        out.push(0x0A); // ModelProto field 1, wire 2
        out.push(inner.len() as u8);
        out.extend_from_slice(&inner);
        out
    }

    #[test]
    fn sentencepiece_protobuf_parses_and_encodes_chinese_and_english() {
        let mut proto = Vec::new();
        proto.extend_from_slice(&encode_sp_entry("<pad>", 0.0));
        proto.extend_from_slice(&encode_sp_entry("<eos>", 0.0));
        proto.extend_from_slice(&encode_sp_entry("<bos>", 0.0));
        proto.extend_from_slice(&encode_sp_entry("<unk>", 0.0));
        proto.extend_from_slice(&encode_sp_entry("赛博", -1.0));
        proto.extend_from_slice(&encode_sp_entry("朋克", -1.0));
        proto.extend_from_slice(&encode_sp_entry("\u{2581}neon", -1.0));
        proto.extend_from_slice(&encode_sp_entry("<0xE5>", -2.0));

        let tmp = std::env::temp_dir().join("miaopic_test_sp.model");
        fs::write(&tmp, &proto).unwrap();
        let tok = LocalTokenizer::load_sentencepiece(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);

        let ids = tok.encode_fixed("赛博朋克 Neon");
        assert_eq!(ids.len(), 64);
        assert_eq!(ids[0], 4);
        assert_eq!(ids[1], 5);
        assert_eq!(ids[2], 6);
        assert_eq!(ids[3], 1); // <eos>
        assert_eq!(ids[4], 0); // <pad>
    }
}
