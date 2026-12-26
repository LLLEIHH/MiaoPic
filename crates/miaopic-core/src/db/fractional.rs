//! 分数索引（Fractional Indexing）：用于 `folders.sort_order` 与 `board_nodes.z_index`。
//!
//! 采用 62 字符集 `0-9A-Za-z`（ASCII 序即字典序）、`INITIAL_LEN = 4`、`MAX_LEN = 64`。

use crate::error::{MiaoError, MiaoResult};

const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// 首个键的长度。
pub const INITIAL_LEN: usize = 4;
const MAX_LEN: usize = 64;

fn mid_char() -> char {
    DIGITS[DIGITS.len() / 2] as char
}

fn digit_index(c: u8) -> Option<usize> {
    DIGITS.iter().position(|&d| d == c)
}

fn exhausted() -> MiaoError {
    MiaoError::InvalidArgs("分数索引键空间已耗尽，需要对该层级重新编号（renumber）".into())
}

fn invalid_key(key: &str) -> MiaoError {
    MiaoError::InvalidArgs(format!("分数索引键含非法字符: {key:?}"))
}

pub fn validate(key: &str) -> MiaoResult<()> {
    if key.is_empty() {
        return Err(MiaoError::InvalidArgs("分数索引键不得为空".into()));
    }
    if key.len() > MAX_LEN {
        return Err(MiaoError::InvalidArgs(format!("分数索引键超长（{} > {MAX_LEN}）", key.len())));
    }
    if !key.bytes().all(|b| digit_index(b).is_some()) {
        return Err(invalid_key(key));
    }
    Ok(())
}

/// 计算严格位于 `prev` 与 `next` 之间的键；`prev >= next` 或空间耗尽时返回 `ERR_INVALID_ARGS`。
pub fn between(prev: Option<&str>, next: Option<&str>) -> MiaoResult<String> {
    match (prev, next) {
        (None, None) => Ok(mid_char().to_string().repeat(INITIAL_LEN)),
        (None, Some(n)) => {
            validate(n)?;
            below_with_limit(n, MAX_LEN)
        }
        (Some(p), None) => {
            validate(p)?;
            above(p)
        }
        (Some(p), Some(n)) => {
            validate(p)?;
            validate(n)?;
            if p >= n {
                return Err(MiaoError::InvalidArgs(format!(
                    "分数索引要求 prev < next，实际 prev={p:?} next={n:?}"
                )));
            }
            midpoint(p, n)
        }
    }
}

/// 严格小于 `n` 的键（在首个非最小位减半；`d == 1` 时必须追加中位字符避免产出尾 `'0'` 死锁键，触达 `max_len` 时返回耗尽错误触发重排）。
fn below_with_limit(n: &str, max_len: usize) -> MiaoResult<String> {
    for (i, &b) in n.as_bytes().iter().enumerate() {
        let d = digit_index(b).ok_or_else(|| invalid_key(n))?;
        if d > 0 {
            let half = d / 2;
            if half == 0 {
                if i + 2 > max_len {
                    return Err(exhausted());
                }
                let mut out = String::with_capacity(i + 2);
                out.push_str(&n[..i]);
                out.push(DIGITS[0] as char);
                out.push(mid_char());
                return if out.as_str() < n { Ok(out) } else { Err(exhausted()) };
            }
            if i + 1 > max_len {
                return Err(exhausted());
            }
            let mut out = String::with_capacity(i + 1);
            out.push_str(&n[..i]);
            out.push(DIGITS[half] as char);
            return if out.as_str() < n { Ok(out) } else { Err(exhausted()) };
        }
    }
    Err(exhausted())
}

/// 严格大于 `p` 的键（从右往左找首个非最大位并按 base-62 步进 +1，全最大时加长一位）。
///
/// 相比逐次折半逼近 `max_digit`（~466 次即触达 `MAX_LEN`），步进分配可在定长 4 位下支撑
/// 逾 700 万次连续末尾追加且不引入 `"0"` 尾部无解间隙。
fn above(p: &str) -> MiaoResult<String> {
    let bytes = p.as_bytes();
    let max_digit = DIGITS.len() - 1;
    for i in (0..bytes.len()).rev() {
        let d = digit_index(bytes[i]).ok_or_else(|| invalid_key(p))?;
        if d < max_digit {
            let mut out = String::with_capacity(p.len());
            out.push_str(&p[..i]);
            out.push(DIGITS[d + 1] as char);
            for _ in (i + 1)..bytes.len() {
                out.push(DIGITS[1] as char);
            }
            if out.as_str() > p {
                return Ok(out);
            }
        }
    }
    if p.len() >= MAX_LEN {
        return Err(exhausted());
    }
    let mut out = String::with_capacity(p.len() + 1);
    out.push_str(p);
    out.push(DIGITS[1] as char);
    Ok(out)
}

/// 计算严格位于 `p` 与 `n` 之间的键（调用方保证 `p < n`）。
fn midpoint(p: &str, n: &str) -> MiaoResult<String> {
    let (pb, nb) = (p.as_bytes(), n.as_bytes());
    let mut out = String::with_capacity(nb.len() + 1);
    let mut i = 0usize;
    while i < pb.len() && i < nb.len() && pb[i] == nb[i] {
        out.push(pb[i] as char);
        i += 1;
    }

    // A: p 是 n 的严格前缀
    if i >= pb.len() {
        let k = below_with_limit(&n[i..], MAX_LEN.saturating_sub(out.len()))?;
        out.push_str(&k);
        return if out.len() <= MAX_LEN && out.as_str() > p && out.as_str() < n {
            Ok(out)
        } else {
            Err(exhausted())
        };
    }
    // B: n 耗尽（与 p < n 矛盾）
    if i >= nb.len() {
        return Err(exhausted());
    }

    let da = digit_index(pb[i]).ok_or_else(|| invalid_key(p))?;
    let db = digit_index(nb[i]).ok_or_else(|| invalid_key(n))?;
    // C: 当前位有间隔，直接取中值
    if db >= da + 2 {
        out.push(DIGITS[(da + db) / 2] as char);
        return Ok(out);
    }

    // D: 相邻（db == da + 1），深入后续位
    out.push(DIGITS[da] as char);
    let (p_rest, n_rest) = (&p[i + 1..], &n[i + 1..]);

    if !p_rest.is_empty() && !n_rest.is_empty() {
        if let Ok(inner) = midpoint(p_rest, n_rest) {
            let mut cand = out.clone();
            cand.push_str(&inner);
            if cand.len() <= MAX_LEN && cand.as_str() > p && cand.as_str() < n {
                return Ok(cand);
            }
        }
    }

    // D1/D2/D4 统一兜底：因该位 p[i] < n[i]，out + p_rest + mid_char 必满足 p < cand < n
    if out.len() + p_rest.len() >= MAX_LEN {
        return Err(exhausted());
    }
    out.push_str(p_rest);
    out.push(mid_char());
    if out.as_str() > p && out.as_str() < n {
        Ok(out)
    } else {
        Err(exhausted())
    }
}

/// 为 `count` 个元素生成均匀间隔的排序键（`u128` 防溢出计算）。
pub fn sequence(count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }
    let base = DIGITS.len() as u128;
    let denom = (count as u128).saturating_add(1);
    let mut len = INITIAL_LEN;
    while base.saturating_pow(len as u32) < denom && len < MAX_LEN {
        len += 1;
    }

    let space = base.saturating_pow(len as u32);
    let out: Vec<String> = (1..=count)
        .map(|i| {
            let idx = i as u128;
            let value = match space.checked_mul(idx) {
                Some(prod) => prod / denom,
                None => (space / denom)
                    .saturating_mul(idx)
                    .saturating_add(((space % denom).saturating_mul(idx)) / denom),
            };
            encode_u128(value, len)
        })
        .collect();

    if out.windows(2).any(|w| w[0] >= w[1]) {
        return Vec::new();
    }
    out
}

fn encode_u128(mut value: u128, len: usize) -> String {
    let base = DIGITS.len() as u128;
    let mut buf = vec![b'0'; len];
    for i in (0..len).rev() {
        buf[i] = DIGITS[(value % base) as usize];
        value /= base;
    }
    String::from_utf8(buf).unwrap_or_else(|_| mid_char().to_string().repeat(len))
}

/// 重排：为 `count` 个兄弟生成等间距新键序列。
pub fn renumber(count: usize) -> Option<Vec<String>> {
    let keys = sequence(count);
    (keys.len() == count).then_some(keys)
}

/// 校验一组键是否严格升序。
pub fn is_strictly_sorted(keys: &[String]) -> bool {
    keys.windows(2).all(|w| w[0] < w[1])
}

#[cfg(test)]
#[path = "fractional_tests.rs"]
mod tests;
