//! 混合逻辑时钟（Hybrid Logical Clock，Phase 2.3 + Phase 5 漂移保护）。
//!
//! 用于无服务端多端并发编辑的全局严格全序比较：
//! - 结合物理毫秒时间戳 `physical_ms`、同毫秒单调逻辑计数器 `logical` 与 `device_id` 决胜负
//! - 规范字符串格式：`{physical_ms:013}-{logical:06}-{device_id}`
//!   该格式在 ASCII 字典序下与 `(physical_ms, logical, device_id)` 数学全序完全等价，
//!   因此在 SQLite 中可直接做字符串比较或索引排序。
//! - 内置前向时钟漂移保护（默认 5 分钟上限），防止单台误设未来时间的设备永久污染全队 LWW 水位。

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 允许吸收的远端未来时钟最大前向漂移（5 分钟 = 300,000 ms）。
pub const MAX_FUTURE_DRIFT_MS: u64 = 5 * 60 * 1000;

/// 13 位十进制物理毫秒上限（保证 `{:013}` 规范串字典序永不破环，覆盖至公元 2286 年）。
pub const MAX_PHYSICAL_MS: u64 = 9_999_999_999_999;

/// 6 位十进制逻辑计数上限（满溢时物理毫秒进 1，保证 `{:06}` 规范串长度恒定）。
pub const MAX_LOGICAL: u32 = 999_999;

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
            physical_ms: physical_ms.min(MAX_PHYSICAL_MS),
            logical: logical.min(MAX_LOGICAL),
            device_id: device_id.into(),
        }
    }

    /// 序列化为字典序可比字符串：`0000000000000-000000-device`。
    pub fn to_canonical(&self) -> String {
        format!(
            "{:013}-{:06}-{}",
            self.physical_ms.min(MAX_PHYSICAL_MS),
            self.logical.min(MAX_LOGICAL),
            self.device_id
        )
    }

    /// 校验该时间戳相对本机当前物理时间是否处于允许的前向漂移范围内。
    pub fn is_within_drift(&self, now_ms: u64) -> bool {
        if now_ms == 0 {
            return self.physical_ms <= MAX_PHYSICAL_MS;
        }
        self.physical_ms <= now_ms.saturating_add(MAX_FUTURE_DRIFT_MS).min(MAX_PHYSICAL_MS)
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
            .ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 逻辑段: {s}")))?;
        let dev = parts
            .next()
            .ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 设备段: {s}")))?;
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

    fn bump_logical(&mut self) {
        if self.last_logical >= MAX_LOGICAL {
            self.last_physical_ms = self.last_physical_ms.saturating_add(1).min(MAX_PHYSICAL_MS);
            self.last_logical = 0;
        } else {
            self.last_logical += 1;
        }
    }

    /// 本地产生一个严格单调递增的新时间戳。
    pub fn tick(&mut self, now_ms: u64) -> HlcTimestamp {
        let clamped_now = now_ms.min(MAX_PHYSICAL_MS);
        if clamped_now > self.last_physical_ms {
            self.last_physical_ms = clamped_now;
            self.last_logical = 0;
        } else {
            self.bump_logical();
        }
        HlcTimestamp::new(self.last_physical_ms, self.last_logical, &self.device_id)
    }

    /// 吸收远端事件的时间戳，确保后续本地事件严格大于漂移阈值内的远端事件；
    /// 若远端时钟超前本机超过 [`MAX_FUTURE_DRIFT_MS`]（5 分钟），自动钳位至允许上界防时钟投毒。
    pub fn receive(&mut self, remote: &HlcTimestamp, now_ms: u64) -> HlcTimestamp {
        let clamped_now = now_ms.min(MAX_PHYSICAL_MS);
        let max_allowed_phys = if clamped_now > 0 {
            clamped_now
                .saturating_add(MAX_FUTURE_DRIFT_MS)
                .min(MAX_PHYSICAL_MS)
        } else {
            MAX_PHYSICAL_MS
        };
        let remote_drifted = remote.physical_ms > max_allowed_phys;
        let eff_remote_phys = remote.physical_ms.min(max_allowed_phys);
        let eff_remote_logical = if remote_drifted {
            0
        } else {
            remote.logical.min(MAX_LOGICAL)
        };

        let max_phys = clamped_now.max(self.last_physical_ms).max(eff_remote_phys);
        if max_phys == self.last_physical_ms && max_phys == eff_remote_phys {
            let next = self.last_logical.max(eff_remote_logical);
            if next >= MAX_LOGICAL {
                self.last_physical_ms = max_phys.saturating_add(1).min(MAX_PHYSICAL_MS);
                self.last_logical = 0;
            } else {
                self.last_physical_ms = max_phys;
                self.last_logical = next + 1;
            }
        } else if max_phys == self.last_physical_ms {
            self.bump_logical();
        } else if max_phys == eff_remote_phys {
            if eff_remote_logical >= MAX_LOGICAL {
                self.last_physical_ms = max_phys.saturating_add(1).min(MAX_PHYSICAL_MS);
                self.last_logical = 0;
            } else {
                self.last_physical_ms = max_phys;
                self.last_logical = eff_remote_logical + 1;
            }
        } else {
            self.last_physical_ms = max_phys;
            self.last_logical = 0;
        }
        HlcTimestamp::new(self.last_physical_ms, self.last_logical, &self.device_id)
    }

    /// 严格校验远端漂移后再吸收时间戳：超前超过 [`MAX_FUTURE_DRIFT_MS`] 时直接返回错误。
    pub fn try_receive(&mut self, remote: &HlcTimestamp, now_ms: u64) -> MiaoResult<HlcTimestamp> {
        if !remote.is_within_drift(now_ms) {
            return Err(MiaoError::InvalidArgs(format!(
                "远端 HLC 时钟前向漂移超限 (remote={}ms, local={}ms, max_drift={}ms)",
                remote.physical_ms, now_ms, MAX_FUTURE_DRIFT_MS
            )));
        }
        Ok(self.receive(remote, now_ms))
    }
}

pub fn system_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_millis() as u64).min(MAX_PHYSICAL_MS))
        .unwrap_or(0)
}
