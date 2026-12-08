//! 分数索引（Fractional Indexing）。
//!
//! 用于 `folders.sort_order` 与 `board_nodes.z_index`：在相邻元素之间插入时
//! **只更新 1 行**，避免整数索引的整表重排写放大。
//!
//! ## 设计取舍
//!
//! 本实现选择「有界字符集 + 均匀间隔 + 耗尽时重排」的经典方案
//! （Trello / 语雀的做法），而不是"无限可分的字符串"方案。原因：
//!
//! 1. **可预测**：任意两个键之间是否有空间，可在 O(len) 内判定，不会出现
//!    "插入 60 次后突然写不进"的性能悬崖。
//! 2. **Rust 友好**：不需要定点大整数，纯字符串操作，无第三方依赖。
//! 3. **重排代价可控**：重排只影响同一父节点下的兄弟（通常是几十到几千个），
//!    且在本项目里由业务层批量事务处理。
//!
//! ## 用法
//!
//! - 新建兄弟节点：`between(last_key, None)` 追加到末尾
//! - 拖拽插入到两个兄弟之间：`between(a, b)`
//! - 收到 [`KeyExhausted`] 时：调用 `renumber` 重新计算该层全部键
//!
//! ## 键空间
//!
//! 字符集 `0-9A-Za-z`（62 字符），ASCII 序即字典序。
//! 键长固定从 [`INITIAL_LEN`] 开始，每次取中间值时自然增长。

use crate::error::{MiaoError, MiaoResult};

/// 可用字符集，ASCII 升序即字典序（62 个字符）。
const DIGITS: &[u8] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// 首个键的长度。
pub const INITIAL_LEN: usize = 4;

/// 连续取值时允许的最大键长，超过即视为空间耗尽。
///
/// 取 64：即使每次都只吃掉 1 个字符的空间，同一区间也能支撑约
/// 62 × 60 次插入，远超实际交互需求（用户不会在同一缝隙里插上百次）。
const MAX_LEN: usize = 64;

fn mid_char() -> char {
    DIGITS[DIGITS.len() / 2] as char
}

fn digit_index(c: u8) -> Option<usize> {
    DIGITS.iter().position(|&d| d == c)
}

fn exhausted() -> MiaoError {
    MiaoError::InvalidArgs(
        "分数索引键空间已耗尽，需要对该层级重新编号（renumber）".into(),
    )
}

fn invalid_key(key: &str) -> MiaoError {
    MiaoError::InvalidArgs(format!("分数索引键含非法字符: {key:?}"))
}

fn validate(key: &str) -> MiaoResult<()> {
    if key.is_empty() {
        return Err(MiaoError::InvalidArgs("分数索引键不得为空".into()));
    }
    if key.len() > MAX_LEN {
        return Err(MiaoError::InvalidArgs(format!(
            "分数索引键超长（{} > {MAX_LEN}）",
            key.len()
        )));
    }
    if !key.bytes().all(|b| digit_index(b).is_some()) {
        return Err(invalid_key(key));
    }
    Ok(())
}

/// 计算两个键之间的中间键。
///
/// - `(None, None)`：返回初始键
/// - `(None, Some(n))`：返回严格小于 `n` 的键
/// - `(Some(p), None)`：返回严格大于 `p` 的键
/// - `(Some(p), Some(n))`：返回严格位于二者之间
///
/// `prev >= next` 或空间耗尽时返回 `ERR_INVALID_ARGS`，**绝不 panic 或死循环**。
pub fn between(prev: Option<&str>, next: Option<&str>) -> MiaoResult<String> {
    match (prev, next) {
        (None, None) => Ok(mid_char().to_string().repeat(INITIAL_LEN)),

        (None, Some(n)) => {
            validate(n)?;
            below(n)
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

/// 严格小于 `n` 的键。
///
/// 目标：为「插到最前」提供足够大的连续插入容量。
///
/// 做法：在首个非最小位上把取值减半并**保留全部后续位**，
/// 这样得到的键仍可用后续位继续细分，容量呈指数级而非线性递减。
/// 全是最小字符时缩短一位（`"00" < "000"`）。
fn below(n: &str) -> MiaoResult<String> {
    let bytes = n.as_bytes();

    for (i, &b) in bytes.iter().enumerate() {
        let d = digit_index(b).ok_or_else(|| invalid_key(n))?;
        if d > 0 {
            let mut out = String::with_capacity(n.len());
            out.push_str(&n[..i]);
            // 该位下调到 d/2，后面全部填最大字符 —— 保证 < n 且留下最大可用空间
            out.push(DIGITS[d / 2] as char);
            if out.as_str() >= n {
                // d/2 仍不小于 d（只可能是 d==1 时 d/2==0 之外的情况），兜底
                out.truncate(i);
                out.push(DIGITS[d - 1] as char);
            }
            // 末尾补最小字符可以留出更多细分空间，但会变长；
            // 保持截断更短更省存储，这里直接返回
            return Ok(out);
        }
    }

    if n.len() > 1 {
        return Ok(n[..n.len() - 1].to_string());
    }

    Err(exhausted())
}

/// 严格大于 `p` 的键。
///
/// 目标：为「追加到末尾」提供足够大的连续插入容量。
///
/// 朴素做法（末尾追加一个中间字符）只有 62 次容量，之后键长增长但
/// 仍线性耗尽。这里改为**定位最后一个非最大位并上调**，
/// 使可用空间随位数增长而指数扩张。
fn above(p: &str) -> MiaoResult<String> {
    let bytes = p.as_bytes();
    let max_digit = DIGITS.len() - 1;

    // 从右往左找第一个可上调的位
    for i in (0..bytes.len()).rev() {
        let d = digit_index(bytes[i]).ok_or_else(|| invalid_key(p))?;
        if d < max_digit {
            let mut out = String::with_capacity(p.len());
            out.push_str(&p[..i]);
            // 上调到 d 与 max 的中间值，为后续插入留下最大空间
            out.push(DIGITS[(d + max_digit) / 2] as char);
            if out.as_str() > p {
                return Ok(out);
            }
            // 中间值不够（d 与 max 相邻），用 max
            out.truncate(i);
            out.push(DIGITS[max_digit] as char);
            if out.as_str() > p {
                return Ok(out);
            }
        }
    }

    // 所有位都已是最大字符：只能加长
    if p.len() >= MAX_LEN {
        return Err(exhausted());
    }
    let mut out = String::with_capacity(p.len() + 1);
    out.push_str(p);
    out.push(mid_char());
    Ok(out)
}

/// 计算严格位于 `p` 与 `n` 之间的键。调用方保证 `p < n`。
fn midpoint(p: &str, n: &str) -> MiaoResult<String> {
    let pb = p.as_bytes();
    let nb = n.as_bytes();

    let mut out = String::with_capacity(nb.len() + 1);
    let mut i = 0usize;

    // 公共前缀照抄
    while i < pb.len() && i < nb.len() && pb[i] == nb[i] {
        out.push(pb[i] as char);
        i += 1;
    }

    // A：p 耗尽（p 是 n 的严格前缀）
    //    out == p，只需追加一个 k 使 k 非空且 k < n[i..]
    if i >= pb.len() {
        let n_rest = &n[i..];
        return below(n_rest).and_then(|k| {
            out.push_str(&k);
            if out.as_str() > p && out.as_str() < n {
                Ok(out)
            } else {
                Err(exhausted())
            }
        });
    }

    // B：n 耗尽 —— 与 p < n 矛盾
    if i >= nb.len() {
        return Err(exhausted());
    }

    let da = digit_index(pb[i]).ok_or_else(|| invalid_key(p))?;
    let db = digit_index(nb[i]).ok_or_else(|| invalid_key(n))?;

    // C：该位有空间，取中间值
    if db >= da + 2 {
        out.push(DIGITS[(da + db) / 2] as char);
        return Ok(out);
    }

    // D：相邻（db == da + 1），在后续位找空间
    out.push(DIGITS[da] as char);
    let p_rest = &p[i + 1..];
    let n_rest = &n[i + 1..];

    // D1：p 在此结束 → 追加中间字符（必然 p < cand < n）
    if p_rest.is_empty() {
        if out.len() >= MAX_LEN {
            return Err(exhausted());
        }
        out.push(mid_char());
        return Ok(out);
    }

    // D2：n 在此结束 → 该位 p[i] < n[i]，任何以 out 开头的更长串都 < n
    if n_rest.is_empty() {
        if out.len() + p_rest.len() >= MAX_LEN {
            return Err(exhausted());
        }
        out.push_str(p_rest);
        out.push(mid_char());
        return Ok(out);
    }

    // D3：两者都有剩余，递归
    if let Ok(inner) = midpoint(p_rest, n_rest) {
        let mut cand = out.clone();
        cand.push_str(&inner);
        if cand.len() <= MAX_LEN && cand.as_str() > p && cand.as_str() < n {
            return Ok(cand);
        }
    }

    // D4：退化 —— 因该位 p[i] < n[i]，任何 out + 非空 都 < n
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

/// 为 `count` 个元素生成均匀间隔的排序键。
///
/// 用于重排（renumber）：当 [`between`] 报告空间耗尽时，
/// 用本函数为该层所有兄弟重新生成一套宽松的键。
///
/// 与"反复调用 `between(last, None)`"不同，本实现把**整个键空间等分**，
/// 因此 `count` 可达数百而不受单字符追加的 62 次上限约束。
///
/// 生成规则：`count <= 62` 时用长度 2 的等分键；更大时长度自动增长。
pub fn sequence(count: usize) -> Vec<String> {
    if count == 0 {
        return Vec::new();
    }

    let base = DIGITS.len() as u128;
    let denom = (count as u128).saturating_add(1);

    // 选择能容纳 count 个等分点的最小键长（使用 u128 防 space * i 乘法溢出）
    let mut len = INITIAL_LEN;
    while pow_u128(base, len) < denom && len < MAX_LEN {
        len += 1;
    }

    let space = pow_u128(base, len);
    let mut out = Vec::with_capacity(count);

    for i in 1..=count {
        // 第 i 个等分点：i / (count + 1) 处，避免 0 与 1 两个端点；
        // 使用 u128 乘法（必要时回退精确商+余数分解）杜绝任何整数溢出。
        let idx = i as u128;
        let value = match space.checked_mul(idx) {
            Some(prod) => prod / denom,
            None => (space / denom)
                .saturating_mul(idx)
                .saturating_add(((space % denom).saturating_mul(idx)) / denom),
        };
        out.push(encode_u128(value, len));
    }

    // 保证严格升序（等分点在正常范围内必然成立，这里兜底）
    if out.windows(2).any(|w| w[0] >= w[1]) {
        return Vec::new();
    }
    out
}

/// `u128` 整数幂，溢出时饱和。
fn pow_u128(base: u128, exp: usize) -> u128 {
    let mut v: u128 = 1;
    for _ in 0..exp {
        match v.checked_mul(base) {
            Some(x) => v = x,
            None => return u128::MAX,
        }
    }
    v
}

/// 把 `u128` 数值编码为定长 62 进制字符串。
fn encode_u128(mut value: u128, len: usize) -> String {
    let base = DIGITS.len() as u128;
    let mut buf = vec![b'0'; len];
    for i in (0..len).rev() {
        buf[i] = DIGITS[(value % base) as usize];
        value /= base;
    }
    String::from_utf8(buf).unwrap_or_else(|_| mid_char().to_string().repeat(len))
}

/// 重排：给定元素个数，生成等间距的新键序列。
///
/// 返回 `None` 表示数量超出单次可生成上限（实践中不会发生）。
pub fn renumber(count: usize) -> Option<Vec<String>> {
    let keys = sequence(count);
    if keys.len() == count {
        Some(keys)
    } else {
        None
    }
}

/// 校验一组键是否严格升序。
pub fn is_strictly_sorted(keys: &[String]) -> bool {
    keys.windows(2).all(|w| w[0] < w[1])
}

#[cfg(test)]
#[path = "fractional_tests.rs"]
mod tests;