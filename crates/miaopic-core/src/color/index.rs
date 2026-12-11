//! 按库缓存的紧凑内存 CIELAB 向量索引（SoA `f32` 平面数组 + 按需懒加载次色 + 三重失效校验）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::Mutex;
use rayon::prelude::*;
use rusqlite::Connection;

use crate::color::Lab;
use crate::db::indexed_fs::normalize_path_key;
use crate::error::MiaoResult;

const MAX_CACHED_LIBRARIES: usize = 4;
const RAYON_PARALLEL_THRESHOLD: usize = 20_000;

/// 色彩匹配范围策略。
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ColorSearchScope {
    /// 仅匹配最主色（`rank == 0`），用于默认 `C=` / `C!` 指令。
    DominantOnly,
    /// 同时匹配主色与显著次色（`rank <= max_rank` 且 `ratio >= min_ratio`），次色附加排序惩罚。
    DominantAndSecondary {
        max_rank: u8,
        min_ratio: f32,
        secondary_penalty: f32,
    },
}

/// 单条色彩检索命中项（按感知色差升序输出）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorHit {
    pub asset_rowid: i64,
    pub delta_e: f32,
    pub sort_score: f32,
    pub rank: u8,
    pub ratio: f32,
}

/// 紧凑结构数组（SoA）内存 CIELAB 向量表。
#[derive(Debug)]
pub struct ColorIndex {
    dom_rowids: Vec<i64>,
    dom_l: Vec<f32>,
    dom_a: Vec<f32>,
    dom_b: Vec<f32>,
    dom_ratio: Vec<f32>,

    // 全色板（rank 0..=7）按需懒加载（默认 DominantOnly 零分配，省 85% RAM）
    all_rowids: Vec<i64>,
    all_ranks: Vec<u8>,
    all_ratios: Vec<f32>,
    all_l: Vec<f32>,
    all_a: Vec<f32>,
    all_b: Vec<f32>,
    has_all: bool,

    fingerprint: (i64, i64),
}

impl ColorIndex {
    /// 仅加载主色（`rank == 0`）紧凑内存索引（比完整加载省约 85% 堆内存与 8× SQL 读盘）。
    pub fn load_dominant_only(conn: &Connection) -> MiaoResult<Self> {
        Self::load_inner(conn, false)
    }

    /// 从 SQLite 连接加载完整 `asset_colors` 紧凑内存索引（回收站状态由外层 SQL 动态过滤）。
    pub fn load(conn: &Connection) -> MiaoResult<Self> {
        Self::load_inner(conn, true)
    }

    fn load_inner(conn: &Connection, include_secondary: bool) -> MiaoResult<Self> {
        let fingerprint = read_table_fingerprint(conn)?;
        let sql = if include_secondary {
            "SELECT a.rowid, ac.rank, ac.lab_l, ac.lab_a, ac.lab_b, ac.ratio
             FROM asset_colors ac JOIN assets a ON a.id = ac.asset_id"
        } else {
            "SELECT a.rowid, 0, ac.lab_l, ac.lab_a, ac.lab_b, ac.ratio
             FROM asset_colors ac JOIN assets a ON a.id = ac.asset_id
             WHERE ac.rank = 0"
        };
        let mut stmt = conn.prepare_cached(sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, f64>(2)?,
                r.get::<_, f64>(3)?,
                r.get::<_, f64>(4)?,
                r.get::<_, f64>(5)?,
            ))
        })?;

        let (mut dom_rowids, mut dom_l, mut dom_a, mut dom_b, mut dom_ratio) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let (mut all_rowids, mut all_ranks, mut all_ratios, mut all_l, mut all_a, mut all_b) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());

        for row in rows {
            let (rowid, rank, l, a, b, ratio) = row?;
            let rank_u8 = rank.clamp(0, 7) as u8;
            let (lf, af, bf, rf) = (l as f32, a as f32, b as f32, (ratio as f32).clamp(0.0, 1.0));
            if rank_u8 == 0 {
                dom_rowids.push(rowid);
                dom_l.push(lf);
                dom_a.push(af);
                dom_b.push(bf);
                dom_ratio.push(rf);
            }
            if include_secondary {
                all_rowids.push(rowid);
                all_ranks.push(rank_u8);
                all_ratios.push(rf);
                all_l.push(lf);
                all_a.push(af);
                all_b.push(bf);
            }
        }

        Ok(Self {
            dom_rowids,
            dom_l,
            dom_a,
            dom_b,
            dom_ratio,
            all_rowids,
            all_ranks,
            all_ratios,
            all_l,
            all_a,
            all_b,
            has_all: include_secondary,
            fingerprint,
        })
    }

    pub fn has_secondary(&self) -> bool {
        self.has_all
    }

    pub fn dominant_len(&self) -> usize {
        self.dom_rowids.len()
    }

    pub fn total_entries(&self) -> usize {
        self.all_rowids.len()
    }

    /// 在内存中执行 CIE76 ΔE 检索并按感知相似度升序返回命中素材 `rowid`。
    pub fn search(&self, target: Lab, max_delta_e: f64, scope: ColorSearchScope) -> Vec<ColorHit> {
        if !max_delta_e.is_finite() || max_delta_e < 0.0 {
            return Vec::new();
        }
        let (tl, ta, tb) = (target.l as f32, target.a as f32, target.b as f32);
        let max_sq = (max_delta_e * max_delta_e) as f32;

        match scope {
            ColorSearchScope::DominantOnly => {
                let mut hits = collect_hits(self.dom_rowids.len(), |i| {
                    let (dl, da, db) = (self.dom_l[i] - tl, self.dom_a[i] - ta, self.dom_b[i] - tb);
                    let sq = dl * dl + da * da + db * db;
                    (sq <= max_sq).then(|| {
                        let de = sq.sqrt();
                        ColorHit {
                            asset_rowid: self.dom_rowids[i],
                            delta_e: de,
                            sort_score: de,
                            rank: 0,
                            ratio: self.dom_ratio[i],
                        }
                    })
                });
                hits.sort_by(|a, b| {
                    a.sort_score
                        .total_cmp(&b.sort_score)
                        .then_with(|| a.asset_rowid.cmp(&b.asset_rowid))
                });
                hits
            }
            ColorSearchScope::DominantAndSecondary {
                max_rank,
                min_ratio,
                secondary_penalty,
            } => {
                let raw_hits = collect_hits(self.all_rowids.len(), |i| {
                    let (rank, ratio) = (self.all_ranks[i], self.all_ratios[i]);
                    if rank > max_rank || (rank > 0 && ratio < min_ratio) {
                        return None;
                    }
                    let (dl, da, db) = (self.all_l[i] - tl, self.all_a[i] - ta, self.all_b[i] - tb);
                    let sq = dl * dl + da * da + db * db;
                    (sq <= max_sq).then(|| {
                        let de = sq.sqrt();
                        ColorHit {
                            asset_rowid: self.all_rowids[i],
                            delta_e: de,
                            sort_score: de + if rank == 0 { 0.0 } else { secondary_penalty },
                            rank,
                            ratio,
                        }
                    })
                });

                let mut best: HashMap<i64, ColorHit> = HashMap::with_capacity(raw_hits.len());
                for hit in raw_hits {
                    best.entry(hit.asset_rowid)
                        .and_modify(|cur| {
                            if hit.sort_score < cur.sort_score
                                || (hit.sort_score == cur.sort_score && hit.rank < cur.rank)
                            {
                                *cur = hit;
                            }
                        })
                        .or_insert(hit);
                }
                let mut deduped: Vec<ColorHit> = best.into_values().collect();
                deduped.sort_by(|a, b| {
                    a.sort_score
                        .total_cmp(&b.sort_score)
                        .then_with(|| a.delta_e.total_cmp(&b.delta_e))
                        .then_with(|| a.rank.cmp(&b.rank))
                        .then_with(|| a.asset_rowid.cmp(&b.asset_rowid))
                });
                deduped
            }
        }
    }
}

fn collect_hits(n: usize, eval: impl Fn(usize) -> Option<ColorHit> + Sync + Send) -> Vec<ColorHit> {
    if n >= RAYON_PARALLEL_THRESHOLD {
        (0..n).into_par_iter().filter_map(eval).collect()
    } else {
        (0..n).filter_map(eval).collect()
    }
}

struct CachedLibraryColors {
    index: Arc<ColorIndex>,
    loaded_gen: u64,
    last_used_tick: u64,
    seen_conns: HashMap<usize, (i64, u64)>,
}

#[derive(Default)]
struct ColorCacheState {
    entries: HashMap<String, CachedLibraryColors>,
    gens: HashMap<String, u64>,
    tick: u64,
}

fn cache_store() -> &'static Mutex<ColorCacheState> {
    static STORE: OnceLock<Mutex<ColorCacheState>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(ColorCacheState::default()))
}

static GLOBAL_GEN: AtomicU64 = AtomicU64::new(1);

fn db_file_key(conn: &Connection) -> Option<String> {
    let mut stmt = conn.prepare("PRAGMA database_list").ok()?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))
        .ok()?;
    let found = rows
        .flatten()
        .find(|(name, _)| name == "main")
        .and_then(|(_, path)| {
            let trimmed = path.trim();
            (!trimmed.is_empty() && trimmed != ":memory:")
                .then(|| normalize_path_key(Path::new(trimmed)))
        });
    found
}

fn conn_state_token(conn: &Connection) -> (usize, i64, u64) {
    let ptr = (conn as *const Connection) as usize;
    let data_ver = conn.query_row("PRAGMA data_version", [], |r| r.get(0)).unwrap_or(0);
    (ptr, data_ver, conn.total_changes())
}

fn read_table_fingerprint(conn: &Connection) -> MiaoResult<(i64, i64)> {
    Ok(conn.query_row(
        "SELECT COALESCE(MAX(rowid), 0), COUNT(*) FROM asset_colors",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?)
}

fn invalidate_key(key: String) {
    let next = GLOBAL_GEN.fetch_add(1, Ordering::Relaxed) + 1;
    let mut state = cache_store().lock();
    state.gens.insert(key.clone(), next);
    state.entries.remove(&key);
}

/// 通知指定库的内存 CIELAB 索引已过期（写入 `asset_colors` 后调用）。
pub fn invalidate(db_path: &Path) {
    invalidate_key(normalize_path_key(db_path));
}

/// 通知指定连接所属库的内存 CIELAB 索引已过期。
pub fn invalidate_conn(conn: &Connection) {
    if let Some(key) = db_file_key(conn) {
        invalidate_key(key);
    }
}

/// 切库或关闭库时立即驱逐并释放该库的内存 CIELAB 索引。
pub fn evict(db_path: &Path) {
    let key = normalize_path_key(db_path);
    let mut state = cache_store().lock();
    state.entries.remove(&key);
    state.gens.remove(&key);
}

/// 关闭数据库连接前注销其地址，防止新连接分配在相同地址触发 `seen_conns` 指针 ABA。
pub fn forget_conn(conn: &Connection) {
    let ptr = (conn as *const Connection) as usize;
    let mut state = cache_store().lock();
    for entry in state.entries.values_mut() {
        entry.seen_conns.remove(&ptr);
    }
}

/// 清空全部缓存的 CIELAB 索引。
pub fn evict_all() {
    let mut state = cache_store().lock();
    state.entries.clear();
    state.gens.clear();
}

/// 获取（或按需构建并缓存）当前数据库连接对应的内存 CIELAB 索引（含全部主次色）。
pub fn load_for_conn(conn: &Connection) -> MiaoResult<Arc<ColorIndex>> {
    load_for_conn_scoped(conn, true)
}

/// 获取（或按需构建并缓存）仅含主色（`rank == 0`）的紧凑内存 CIELAB 索引（比全色板省 85% RAM）。
pub fn load_dominant_for_conn(conn: &Connection) -> MiaoResult<Arc<ColorIndex>> {
    load_for_conn_scoped(conn, false)
}

fn load_for_conn_scoped(conn: &Connection, need_secondary: bool) -> MiaoResult<Arc<ColorIndex>> {
    let Some(key) = db_file_key(conn) else {
        return Ok(Arc::new(ColorIndex::load_inner(conn, need_secondary)?));
    };

    let (conn_ptr, data_ver, total_changes) = conn_state_token(conn);

    // 1. 快路径：检查缓存与连接状态令牌，并快照当前 gen 防止并发写入后陈旧加载回灌投毒
    let (gen_before, fp_candidate) = {
        let mut guard = cache_store().lock();
        let state = &mut *guard;
        let cur_gen = state.gens.get(&key).copied().unwrap_or(0);
        if let Some(entry) = state
            .entries
            .get_mut(&key)
            .filter(|e| e.loaded_gen == cur_gen && (!need_secondary || e.index.has_all))
        {
            match entry.seen_conns.get(&conn_ptr) {
                Some(&prev) if prev == (data_ver, total_changes) => {
                    state.tick += 1;
                    entry.last_used_tick = state.tick;
                    return Ok(Arc::clone(&entry.index));
                }
                None => (cur_gen, Some((Arc::clone(&entry.index), entry.index.fingerprint))),
                Some(_) => (cur_gen, None),
            }
        } else {
            (cur_gen, None)
        }
    };

    if let Some((cached_idx, cached_fp)) = fp_candidate {
        if read_table_fingerprint(conn)? == cached_fp {
            let mut guard = cache_store().lock();
            let state = &mut *guard;
            let cur_gen = state.gens.get(&key).copied().unwrap_or(0);
            if cur_gen == gen_before {
                if let Some(e) = state
                    .entries
                    .get_mut(&key)
                    .filter(|e| e.loaded_gen == cur_gen && (!need_secondary || e.index.has_all))
                {
                    state.tick += 1;
                    e.last_used_tick = state.tick;
                    e.seen_conns.insert(conn_ptr, (data_ver, total_changes));
                    return Ok(Arc::clone(&e.index));
                }
                return Ok(cached_idx);
            }
        }
    }

    // 2. 缓存未命中或需要从主色视图升级为完整全色板
    let load_gen = cache_store().lock().gens.get(&key).copied().unwrap_or(0);
    let fresh = Arc::new(ColorIndex::load_inner(conn, need_secondary)?);
    let (conn_ptr2, data_ver2, total_changes2) = conn_state_token(conn);

    let mut state = cache_store().lock();
    let cur_gen = state.gens.get(&key).copied().unwrap_or(0);
    if cur_gen == load_gen {
        let existing_stronger = state
            .entries
            .get(&key)
            .is_some_and(|e| e.loaded_gen == cur_gen && e.index.has_all && !fresh.has_all);
        if !existing_stronger {
            state.tick += 1;
            let now_tick = state.tick;
            state.entries.insert(
                key.clone(),
                CachedLibraryColors {
                    index: Arc::clone(&fresh),
                    loaded_gen: cur_gen,
                    last_used_tick: now_tick,
                    seen_conns: HashMap::from([(conn_ptr2, (data_ver2, total_changes2))]),
                },
            );
        }
    }

    while state.entries.len() > MAX_CACHED_LIBRARIES {
        let Some(old_k) = state
            .entries
            .iter()
            .filter(|(k, _)| *k != &key)
            .min_by_key(|(_, v)| v.last_used_tick)
            .map(|(k, _)| k.clone())
        else {
            break;
        };
        state.entries.remove(&old_k);
    }

    Ok(fresh)
}

/// 便捷入口：按检索范围按需加载库内存索引并执行 ΔE 色彩检索。
pub fn search_conn(
    conn: &Connection,
    target: Lab,
    max_delta_e: f64,
    scope: ColorSearchScope,
) -> MiaoResult<Vec<ColorHit>> {
    let need_secondary = matches!(scope, ColorSearchScope::DominantAndSecondary { .. });
    let idx = load_for_conn_scoped(conn, need_secondary)?;
    Ok(idx.search(target, max_delta_e, scope))
}
