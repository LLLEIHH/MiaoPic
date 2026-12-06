//! 混合逻辑时钟（Hybrid Logical Clock，Phase 2.3）。
//!
//! 用于无服务端多端并发编辑的全局严格全序比较（`miaopic_v1_3.md §八.2.2`）：
//! - 结合物理毫秒时间戳 `physical_ms`、同毫秒单调逻辑计数器 `logical` 与 `device_id` 决胜负
//! - 规范字符串格式：`{physical_ms:013}-{logical:06}-{device_id}`
//!   该格式在 ASCII 字典序下与 `(physical_ms, logical, device_id)` 数学全序完全等价，
//!   因此在 SQLite 中可直接做字符串比较或索引排序。

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 混合逻辑时钟时间戳。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct HlcTimestamp {
    pub physical_ms: u64,
    pub logical: u32,
    pub device_id: String,
}

impl HlcTimestamp {
    pub fn new(physical_ms: u64, logical: u32, device_id: impl Into<String>) -> Self {
        Self {
            physical_ms,
            logical,
            device_id: device_id.into(),
        }
    }

    /// 序列化为字典序可比字符串：`0000000000000-000000-device`。
    pub fn to_canonical(&self) -> String {
        format!(
            "{:013}-{:06}-{}",
            self.physical_ms, self.logical, self.device_id
        )
    }

    /// 比较两条规范 HLC 字符串；空串视为最旧（永败给任何合法 HLC）。
    pub fn compare_canonical(a: &str, b: &str) -> Ordering {
        if a.is_empty() && b.is_empty() {
            return Ordering::Equal;
        }
        if a.is_empty() {
            return Ordering::Less;
        }
        if b.is_empty() {
            return Ordering::Greater;
        }
        match (a.parse::<HlcTimestamp>(), b.parse::<HlcTimestamp>()) {
            (Ok(ta), Ok(tb)) => ta.cmp(&tb),
            _ => a.cmp(b),
        }
    }
}

impl Ord for HlcTimestamp {
    fn cmp(&self, other: &Self) -> Ordering {
        self.physical_ms
            .cmp(&other.physical_ms)
            .then_with(|| self.logical.cmp(&other.logical))
            .then_with(|| self.device_id.cmp(&other.device_id))
    }
}

impl PartialOrd for HlcTimestamp {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for HlcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_canonical())
    }
}

impl FromStr for HlcTimestamp {
    type Err = MiaoError;

    fn from_str(s: &str) -> MiaoResult<Self> {
        let mut parts = s.splitn(3, '-');
        let p_str = parts
            .next()
            .ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 时间戳: {s}")))?;
        let l_str = parts
            .next()
            .ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 时间戳: {s}")))?;
        let dev = parts
            .next()
            .ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 时间戳: {s}")))?;
        if dev.is_empty() {
            return Err(MiaoError::InvalidArgs(format!("HLC 缺少 device_id: {s}")));
        }
        let physical_ms = p_str
            .parse::<u64>()
            .map_err(|_| MiaoError::InvalidArgs(format!("非法 HLC 物理时间: {s}")))?;
        let logical = l_str
            .parse::<u32>()
            .map_err(|_| MiaoError::InvalidArgs(format!("非法 HLC 逻辑计数: {s}")))?;
        Ok(Self {
            physical_ms,
            logical,
            device_id: dev.to_string(),
        })
    }
}

/// 单设备 HLC 时钟发生器。
#[derive(Debug, Clone)]
pub struct HlcClock {
    device_id: String,
    last_physical_ms: u64,
    last_logical: u32,
}

impl HlcClock {
    pub fn new(device_id: impl Into<String>) -> Self {
        Self {
            device_id: device_id.into(),
            last_physical_ms: 0,
            last_logical: 0,
        }
    }

    /// 本地产生一个严格单调递增的新时间戳。
    pub fn tick(&mut self, now_ms: u64) -> HlcTimestamp {
        if now_ms > self.last_physical_ms {
            self.last_physical_ms = now_ms;
            self.last_logical = 0;
        } else {
            self.last_logical = self.last_logical.saturating_add(1);
        }
        HlcTimestamp::new(self.last_physical_ms, self.last_logical, &self.device_id)
    }

    /// 吸收远端事件的时间戳，确保后续本地事件严格大于已见的远端事件（抗时钟漂移）。
    pub fn receive(&mut self, remote: &HlcTimestamp, now_ms: u64) -> HlcTimestamp {
        let max_phys = now_ms.max(self.last_physical_ms).max(remote.physical_ms);
        if max_phys == self.last_physical_ms && max_phys == remote.physical_ms {
            self.last_logical = self.last_logical.max(remote.logical).saturating_add(1);
        } else if max_phys == self.last_physical_ms {
            self.last_logical = self.last_logical.saturating_add(1);
        } else if max_phys == remote.physical_ms {
            self.last_logical = remote.logical.saturating_add(1);
        } else {
            self.last_logical = 0;
        }
        self.last_physical_ms = max_phys;
        HlcTimestamp::new(self.last_physical_ms, self.last_logical, &self.device_id)
    }
}

pub fn system_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
