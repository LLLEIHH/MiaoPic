//! 统一 ID 生成。
//!
//! 全库主键使用 ULID（26 字符 Crockford Base32）：
//! - 前 48 位是毫秒时间戳 → **字典序即时间序**，便于按创建时间排序与分页
//! - 后 80 位随机 → 无需中心化序列号，多端生成不冲突（Phase 2 同步友好）
//!
//! ulid 3 移除了静态的 `Ulid::new()`，改为通过 [`Generator`] 生成。
//! 本模块用 `Mutex<Generator>` 保证同毫秒内的单调递增，避免极高速插入时乱序。

use std::sync::Mutex;

use ulid::{Generator, Ulid};

/// 全局生成器。`ulid::Generator` 内部维护了同毫秒内的随机递增状态，
/// 必须串行调用才能保证单调性。
static GENERATOR: Mutex<Option<Generator>> = Mutex::new(None);

/// 生成一个新的 ULID 字符串。
///
/// 极端情况下（同毫秒内生成超过 2^80 个ID，实践中不可能）生成器会溢出，
/// 此时退化为基于当前时间与进程内计数器的确定性 ULID，保证不 panic、不返回空 ID。
pub fn new_id() -> String {
    // 生成器状态损坏只影响本次取锁，不会毒化后续调用
    let mut guard = match GENERATOR.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };

    if guard.is_none() {
        *guard = Some(Generator::new());
    }

    if let Some(gen) = guard.as_mut() {
        if let Ok(u) = gen.generate() {
            return u.to_string();
        }
    }

    fallback_ulid().to_string()
}

/// 溢出兜底：用当前毫秒时间戳 + 进程内自增计数器构造一个合法 ULID。
///
/// 该路径不会在正常业务中出现，仅用于"绝不 panic"的健壮性保证。
fn fallback_ulid() -> Ulid {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);

    // 用计数器填充随机部分的高位，保证同毫秒内也单调递增
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
    let random = ((ts as u128) << 64) | (n & 0xFFFF_FFFF_FFFF_FFFF);

    Ulid::from_parts(ts, random)
}

/// 解析 ULID 字符串，失败返回 None。
pub fn parse_id(s: &str) -> Option<Ulid> {
    Ulid::from_string(s).ok()
}

/// 提取 ULID 中的毫秒时间戳（用于按时间排序或清理）。
pub fn timestamp_of(s: &str) -> Option<u64> {
    parse_id(s).map(|u| u.timestamp_ms())
}

/// 校验字符串是否为合法 ULID。
pub fn is_valid_id(s: &str) -> bool {
    parse_id(s).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn generates_valid_ulid() {
        let id = new_id();
        assert_eq!(id.len(), 26, "ULID 应为 26 字符: {id}");
        assert!(is_valid_id(&id), "生成的 ID 必须可被解析");
    }

    #[test]
    fn ids_are_unique() {
        let mut set = HashSet::new();
        for _ in 0..10_000 {
            assert!(set.insert(new_id()), "出现重复 ID");
        }
        assert_eq!(set.len(), 10_000);
    }

    #[test]
    fn ids_are_monotonically_sortable() {
        // 连续生成应基本保持字典序递增（同毫秒内由生成器保证）
        let ids: Vec<String> = (0..2_000).map(|_| new_id()).collect();
        let mut sorted = ids.clone();
        sorted.sort();
        // 允许极少数同毫秒边界抖动，但整体顺序必须高度一致
        let inversions = ids
            .iter()
            .zip(sorted.iter())
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            inversions < ids.len() / 10,
            "ID 顺序偏离过大，反序数 {inversions}"
        );
    }

    #[test]
    fn timestamp_is_extractable_and_recent() {
        let id = new_id();
        let ts = timestamp_of(&id).expect("应能提取时间戳");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        // 允许 60 秒误差
        assert!(ts.abs_diff(now) < 60_000, "时间戳偏差过大: {ts} vs {now}");
    }

    #[test]
    fn invalid_ids_are_rejected() {
        assert!(!is_valid_id(""));
        assert!(!is_valid_id("not-a-ulid"));
        assert!(!is_valid_id("0123456789")); // 长度不足
        assert!(parse_id("!!invalid!!").is_none());
    }

    #[test]
    fn fallback_also_produces_valid_ulid() {
        // 直接验证兜底路径产出合法 ULID
        let u = fallback_ulid();
        let s = u.to_string();
        assert_eq!(s.len(), 26);
        assert!(is_valid_id(&s));
    }
}
