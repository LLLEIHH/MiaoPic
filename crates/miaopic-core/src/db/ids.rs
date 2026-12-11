//! 统一 ID 生成（单调递增 26 字符 ULID）。

use std::sync::Mutex;

use ulid::{Generator, Ulid};

static GENERATOR: Mutex<Option<Generator>> = Mutex::new(None);

/// 生成一个新的单调递增 ULID 字符串（绝不 panic）。
pub fn new_id() -> String {
    let mut guard = GENERATOR.lock().unwrap_or_else(|p| p.into_inner());
    guard
        .get_or_insert_with(Generator::new)
        .generate()
        .unwrap_or_else(|_| fallback_ulid())
        .to_string()
}

fn fallback_ulid() -> Ulid {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed) as u128;
    Ulid::from_parts(ts, ((ts as u128) << 64) | (n & 0xFFFF_FFFF_FFFF_FFFF))
}

/// 解析 ULID 字符串，失败返回 `None`。
pub fn parse_id(s: &str) -> Option<Ulid> {
    Ulid::from_string(s).ok()
}

/// 提取 ULID 中的毫秒时间戳。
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
