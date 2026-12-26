//! 混合逻辑时钟（HLC）：`{physical_ms:013}-{logical:06}-{device_id}`，带 5 分钟前向漂移钳位。

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::error::{MiaoError, MiaoResult};

/// 允许吸收的远端未来时钟最大前向漂移（5 分钟）。
pub const MAX_FUTURE_DRIFT_MS: u64 = 5 * 60 * 1000;
/// 13 位物理毫秒上限（保证字典序恒定）。
pub const MAX_PHYSICAL_MS: u64 = 9_999_999_999_999;
/// 6 位逻辑计数上限（满溢时物理毫秒进 1）。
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

    pub fn to_canonical(&self) -> String {
        format!(
            "{:013}-{:06}-{}",
            self.physical_ms.min(MAX_PHYSICAL_MS),
            self.logical.min(MAX_LOGICAL),
            self.device_id
        )
    }

    pub fn is_within_drift(&self, now_ms: u64) -> bool {
        if now_ms == 0 {
            self.physical_ms <= MAX_PHYSICAL_MS
        } else {
            self.physical_ms <= now_ms.saturating_add(MAX_FUTURE_DRIFT_MS).min(MAX_PHYSICAL_MS)
        }
    }

    /// 比较规范 HLC 串；空串或畸形串永败给任何合法 HLC，防止 `"zzzz"` 劫持 LWW。
    pub fn compare_canonical(a: &str, b: &str) -> Ordering {
        match (a.is_empty(), b.is_empty()) {
            (true, true) => Ordering::Equal,
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            (false, false) => match (a.parse::<HlcTimestamp>(), b.parse::<HlcTimestamp>()) {
                (Ok(ta), Ok(tb)) => ta.cmp(&tb),
                (Ok(_), Err(_)) => Ordering::Greater,
                (Err(_), Ok(_)) => Ordering::Less,
                (Err(_), Err(_)) => a.cmp(b),
            },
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
        let p_str = parts.next().ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 时间戳: {s}")))?;
        let l_str = parts.next().ok_or_else(|| MiaoError::InvalidArgs(format!("非法 HLC 逻辑段: {s}")))?;
        let dev = parts.next().filter(|d| !d.is_empty())
            .ok_or_else(|| MiaoError::InvalidArgs(format!("HLC 缺少 device_id: {s}")))?;
        let physical_ms = p_str.parse::<u64>().map_err(|_| MiaoError::InvalidArgs(format!("非法 HLC 物理时间: {s}")))?;
        let logical = l_str.parse::<u32>().map_err(|_| MiaoError::InvalidArgs(format!("非法 HLC 逻辑计数: {s}")))?;
        Ok(Self { physical_ms, logical, device_id: dev.to_string() })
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
        Self { device_id: device_id.into(), last_physical_ms: 0, last_logical: 0 }
    }

    fn advance(&mut self, phys: u64, base_logical: Option<u32>) -> HlcTimestamp {
        match base_logical {
            Some(l) if l >= MAX_LOGICAL => {
                self.last_physical_ms = phys.saturating_add(1).min(MAX_PHYSICAL_MS);
                self.last_logical = 0;
            }
            Some(l) => {
                self.last_physical_ms = phys;
                self.last_logical = l + 1;
            }
            None => {
                self.last_physical_ms = phys;
                self.last_logical = 0;
            }
        }
        HlcTimestamp::new(self.last_physical_ms, self.last_logical, &self.device_id)
    }

    pub fn tick(&mut self, now_ms: u64) -> HlcTimestamp {
        let now = now_ms.min(MAX_PHYSICAL_MS);
        if now > self.last_physical_ms {
            self.advance(now, None)
        } else {
            self.advance(self.last_physical_ms, Some(self.last_logical))
        }
    }

    /// 吸收远端时间戳（超前 > 5 分钟时自动钳位至允许上界防时钟投毒）。
    pub fn receive(&mut self, remote: &HlcTimestamp, now_ms: u64) -> HlcTimestamp {
        let now = now_ms.min(MAX_PHYSICAL_MS);
        let max_allowed = if now > 0 {
            now.saturating_add(MAX_FUTURE_DRIFT_MS).min(MAX_PHYSICAL_MS)
        } else {
            MAX_PHYSICAL_MS
        };
        let eff_phys = remote.physical_ms.min(max_allowed);
        let eff_logical = if remote.physical_ms > max_allowed { 0 } else { remote.logical.min(MAX_LOGICAL) };
        let max_phys = now.max(self.last_physical_ms).max(eff_phys);
        let base_logical = match (max_phys == self.last_physical_ms, max_phys == eff_phys) {
            (true, true) => Some(self.last_logical.max(eff_logical)),
            (true, false) => Some(self.last_logical),
            (false, true) => Some(eff_logical),
            (false, false) => None,
        };
        self.advance(max_phys, base_logical)
    }

    /// 仅以历史水位基线推进时钟（受前向漂移钳位保护），不强制拉升至当前挂钟时间，
    /// 确保离线/延迟编辑在 `tick(changed_at)` 时保留真实历史先后顺序。
    pub fn seed_from_watermark(&mut self, wm: &HlcTimestamp, now_ms: u64) {
        let now = now_ms.min(MAX_PHYSICAL_MS);
        let max_allowed = if now > 0 {
            now.saturating_add(MAX_FUTURE_DRIFT_MS).min(MAX_PHYSICAL_MS)
        } else {
            MAX_PHYSICAL_MS
        };
        let eff_phys = wm.physical_ms.min(max_allowed);
        let eff_logical = if wm.physical_ms > max_allowed { 0 } else { wm.logical.min(MAX_LOGICAL) };
        if (eff_phys, eff_logical) > (self.last_physical_ms, self.last_logical) {
            self.last_physical_ms = eff_phys;
            self.last_logical = eff_logical;
        }
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seed_from_watermark_preserves_offline_edit_timestamps() {
        let mut clock = HlcClock::new("dev_a");
        let wm = HlcTimestamp::new(1_000, 3, "dev_b");
        // 即使同步发生在 t=5000，仅从 t=1000 水位播种后，t=2000 的离线修改仍应戳在 2000 而非被抬升到 5000
        clock.seed_from_watermark(&wm, 5_000);
        let offline_edit_ts = clock.tick(2_000);
        assert_eq!(offline_edit_ts.physical_ms, 2_000);
        assert_eq!(offline_edit_ts.logical, 0);
    }
}
